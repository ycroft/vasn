# `vasn` 性能优化路线与当前实测全景 (`docs/perf-roadmap.md`)

> **定位**：`vasn` 当前唯一的**活跃性能全景基线与优化路线图**（严格基于 **v2 LTE 现网真实话务基线**，先聚焦纯性能：时延与吞吐，按实测 ROI 排序）。
> **分析方法**：三步自顶向下分析流程见 [`docs/perf-analysis-methodology.md`](perf-analysis-methodology.md)（`evolve.py top` 按 APER / UPER 排 TOP 码流 → `evolve.py inspect` 单条 `callgrind`/`cachegrind`/结构统计 + 双架构 ASM/`llvm-mca` → 跨全量语料归纳结构规律）。
> **口径与翻篇说明**：
> - 主基线与门禁仅测**开箱即用两档**——**`Pure Table`（`--unroll none`）** 与 **`Auto-Unroll`（`--unroll auto`）**（S1AP/X2AP 默认开启 `--flatten-protocol-ie`）；手工 `--hot`（原 `guided`）与 `--unroll all` 不纳入默认性能基线。
> - 早期 v1 17 条手工小样本（含旧 `Hot-Guided` 数据及基于旧样本的推断）已全部翻篇，不再保留在本路线图中；历史迭代原始记录（`M1–M6`，Entries `#0–#11`）完整归档于只增不删的 [`docs/perf-ledger.md`](perf-ledger.md)。未来引入 5G NR 现网话务基线时，将按同一套实测流程独立建表与定位。

---

## 1. 当前性能全景（v2 LTE 现网真实话务，`v0.6.0` + `v2-#1..#5`）

### 1.1 规范基线回放（[`benches/snapshots/baseline.json`](../benches/snapshots/baseline.json)，`AVX2+BMI2`）

> 硬件与隔离环境：`Intel Xeon Platinum 8581C @ 2.10GHz`；分档隔离二进制（`bench_{table,auto}_{swar,avx2}` + `bench_simd_{swar,avx2}`）；**测试加固**：绑核至独立非 0 号核心 + 关闭 ASLR（`setarch x86_64 -R`）+ 固定 64B 函数对齐（`-C llvm-args=-align-all-functions=6`，全部跟踪函数 `addr_mod64 = 0`）+ SIMD 基准输入/输出缓冲区 64B 对齐（消除 `argv` 长度引起的栈跨行抖动）+ 丢弃 OS 抢占/KVM `steal` 轮次 + 每场景 `3 pass × 7 rounds = 21` 样本正反交错汇总。
> 4-ISA 审计：`AVX2+BMI2=2008, NEON=1078, SVE=676, AVX-512=1179`。语料由 [`benches/lte-live-traffic/`](../benches/lte-live-traffic/) 生成（126 条 3GPP Rel-17 码流，`1 B .. 22,041 B`，全部通过全深度往返与 `tshark 4.2.2` 零告警校验）；S1AP/X2AP/UL-DCCH 均执行**真实基站全深度递归解包与零拷贝原地编码**。

| 场景与接口回放 | 均长 | `Pure Table` Dec / Enc | `Auto-Unroll` Dec / Enc | `Table/Auto` Dec / Enc | `Auto` 吞吐 Dec / Enc | `AVX2/SWAR` (`Auto`) | `v2-#5` 变化 (`Auto`) | 实测结论 |
| :--- | ---: | ---: | ---: | :---: | ---: | :---: | ---: | :--- |
| **`urban_macro` · `lte-rrc`** (12-root Uu) | 85.1 B | `575.5 / 555.6 ns` | **`338.7 / 317.9 ns`** | **`1.70× / 1.75×`** | **`2.01 / 2.14 Gbps`** | `1.08× / 1.03×` | `+0.1% / -1.3%` | Uu 解/编码保持 **`2.01 / 2.14 Gbps`** |
| **`urban_macro` · `s1ap`** (Flat-IE 深层) | 1,368.4 B | `27.99 / 29.70 µs` | **`7.46 / 6.36 µs`** | **`3.75× / 4.67×`** | **`1.47 / 1.72 Gbps`** | `1.07× / 1.00×` | **`-7.8% / -6.1%`** | 解/编码跃至 **`1.47 / 1.72 Gbps`**，`Table/Auto` 达 `3.75×/4.67×` |
| **`urban_macro` · `x2ap`** (Flat-IE 深层) | 2,471.0 B | `50.84 / 52.81 µs` | **`13.65 / 10.56 µs`** | **`3.72× / 5.00×`** | **`1.45 / 1.87 Gbps`** | `0.96× / 1.04×` | **`-7.2% / -13.7%`** | 编码 `Table/Auto` 首次达 **`5.00×`**，吞吐 **`1.45 / 1.87 Gbps`** |
| **`urban_macro` · `all`** (三接口交错) | 658.0 B | `13.54 / 14.78 µs` | **`3.85 / 3.59 µs`** | **`3.52× / 4.12×`** | **`1.37 / 1.47 Gbps`** | `1.03× / 1.03×` | **`-7.5% / -7.6%`** | 三接口混合解/编码达 **`1.37 / 1.47 Gbps`**（交错 A/B `-5.3%/-8.1%`） |
| **`high_mobility` · `lte-rrc`** (Uu 切换/重建) | 73.3 B | `718.7 / 578.6 ns` | **`390.8 / 369.3 ns`** | **`1.84× / 1.57×`** | **`1.50 / 1.59 Gbps`** | `1.05× / 1.00×` | `-0.2% / -1.1%` | 切换/测量场景 `Auto` 保持 `1.50 / 1.59 Gbps` |
| **`high_mobility` · `all`** (高频切换混合) | 751.1 B | `15.60 / 16.82 µs` | **`4.38 / 3.90 µs`** | **`3.56× / 4.32×`** | **`1.37 / 1.54 Gbps`** | `1.04× / 1.18×` | **`-8.4% / -21.3%`** | 切换混合解/编码达 **`1.37 / 1.54 Gbps`**（交错 A/B `-8.4%/-8.8%`） |
| **`endc_anchor` · `lte-rrc`** (EN-DC Uu) | 94.2 B | `633.1 / 617.8 ns` | **`335.3 / 312.7 ns`** | **`1.89× / 1.98×`** | **`2.25 / 2.41 Gbps`** | `1.11× / 1.08×` | **`-3.8% / -6.9%`** | Uu 解/编码双双突破 **`2.25 / 2.41 Gbps`** |
| **`endc_anchor` · `all`** (4G EN-DC 锚点) | 798.2 B | `13.05 / 14.27 µs` | **`3.72 / 3.39 µs`** | **`3.51× / 4.20×`** | **`1.72 / 1.88 Gbps`** | `1.05× / 1.04×` | **`-4.4% / -6.8%`** | 三接口混合解/编码飙至 **`1.72 / 1.88 Gbps`** |

- **链接后二进制体积基线（`bench_{table,auto}_avx2`，64B 对齐，零 `Clone` 符号，`.text + .rodata` 合计，按 `1,000 B = 1 KB` 精确对齐 `nm` 字节）**：
  - `lte_rrc`（12-root）：`table` **228.9 KB**（`.T` **29.9 KB**，`v2-#5` **`-7.4%`**） / `auto` **1,004.5 KB**（`.T` **886.3 KB**，`v2-#5` **`-44.8 KB` / `-4.8%`**）
  - `s1ap`（3-root Flat-IE）：`table` **55.4 KB**（`.T` **16.4 KB**，`+0.0%`） / `auto` **132.2 KB**（`.T` **99.5 KB**，`-0.0%`）
  - `x2ap`（1-root Flat-IE）：`table` **70.4 KB**（`.T` **12.1 KB**，`-2.9%`） / `auto` **213.5 KB**（`.T` **167.3 KB**，`-0.6%`）
  - 含公共运行时整包：`table` **`633.0 KB` (`-2.7 KB` / `-0.43%`)** / `auto` **`1,637.8 KB` (`-45.0 KB` / `-2.67%`；相对 `ed69798` 累计净缩 `-126.6 KB` / `-7.2%`)**
- **`vasn-simd` 11 项微基准（`AVX2+BMI2 / SWAR`，64B 缓冲区对齐）**：
  - 高收益：`10b_off0` **3.53×/2.67×**、`12b_off0` **2.99×/2.71×**、`16b_off0` **3.29×/2.18×**、`ioc_u16` **3.77×**、`char_str` **13.36×**；
  - 待补齐：`simd_bit_copy_64b_unaligned`（`1.24×`，非对齐尾部回落标量）、`simd_preamble_64b` 索引提取（`1.06×`，仍透传标量 `swar`）。

### 1.2 自顶向下实测瓶颈汇总（`lte_urban_macro`，`v2-#3..#5` `evolve.py top` 与 `callgrind` 实测）

| 协议与代表码流 | 长度 / 频次 | `Auto` Dec / Enc (`ns/B`) | `Table/Auto` (D/E) | 当前进展与剩余主要热点 |
| :--- | ---: | ---: | :---: | :--- |
| **UPER 重型**：`s1ap_init_ctx_setup_apple_flagship` *(`[inner-UPER]`)* | 18,107 B / 11× *(~92% 全局混合 CPU)* | **`86.4 µs` (`4.77`) / `58.6 µs` (`3.24`)** | **`3.53× / 5.77×`** | `v2-#5` `callgrind Ir` 再降 **`-5.62% Dec / -8.62% Enc`**（间接分支误预测 `Bim` 骤降 `-62.8% / -56.6%`），单条吞吐达 **`1.68 / 2.47 Gbps`**；剩余热点转向未展开中层表驱动与 `__memcpy`/位切片复制 |
| **UPER 高频小包**：`lte_meas_rpt_a3` | 39 B / 51× | **`205.9 ns` (`5.28`) / `144.4 ns` (`3.70`)** | **`2.83× / 3.39×`** | 编码突破 **`2.16 Gbps`**，`Table/Auto` 扩大至 `2.83× / 3.39×` |
| **UPER 中包**：`lte_reconfig_init_drb` | 221 B / 45× | **`1,080.3 ns` (`4.89`) / `962.5 ns` (`4.35`)** | **`2.16× / 2.11×`** | 剩余热点为表引擎 `CHOICE` (`12.6%`) + `fields_fast`/`sequence` (`30%+`) + `extensions` (`8.5%`) + `>64b` `copy_bits_unaligned` (`5.5%–9.3%`) |
| **APER TOP #1**：`s1ap_ue_ctx_rel_cmd` *(`--outer-only`)* | 26 B / 50× *(6.2% APER CPU)* | **`165.7 ns` (`6.37`) / `114.0 ns` (`4.38`)** | `0.97× / 0.96×` | 纯非列表扁平 IE 短包；剩余热点：`FlatIe` 头解码 + `decode_constrained_int` + 表驱动字段循环（`M7-A2` + `M9` 主攻目标） |
| **APER 高频列表**：`s1ap_init_ctx_setup_resp` *(`--outer-only`)* | 71 B / 44× *(9.0% APER CPU)* | **`274.6 ns` (`3.87`) / `183.4 ns` (`2.58`)** | **`1.44× / 1.66×`** | 编码突破 **`3.10 Gbps`**；外层 `FlatIe` + `constrained_int` 为剩余主热点 |
| **APER 切换状态**：`x2ap_sn_status_transfer` *(`--outer-only`)* | 69 B / 10× | **`284.3 ns` (`4.12`) / `181.4 ns` (`2.63`)** | **`1.64× / 2.21×`** | 编码达 **`3.04 Gbps`**；剩余热点为 `decode_constrained_int` + `FlatIe` |

---

## 2. 活跃待实施优化路线（严格按 `v2-#5` 后实测 ROI 排序）

| 里程碑 | 优化主题 | 优先级 | 覆盖范围 | 核心实测问题与方案 |
| :--- | :--- | :---: | :--- | :--- |
| **`M7` *(续)*** | UPER/APER 表引擎瘦身 (`M7-B`) + APER 约束整数拆分 (`M7-A2`) | **`P0-1`** | Uu `LTE-RRC` 76% 热点、`Pure Table` 92% 热点、纯 APER | `M7-B`：`decode_choice_into_trusted` 去闭包 + 冷臂外提（占 `conn_setup` `16.6%`）、`extensions` 无扩展直清（占 `8.5%–14.5%`）、合并双层 `match kind`；`M7-A2`：APER `constrained_int` 冷分支外提 |
| **`M9`** | APER（S1AP/X2AP）`FlatIe` 热路径融合与非列表容器展开评估 | **`P1-1`** | 外层 S1AP / X2AP 全量 APER 短/中包 | 融合扁平 IE 头读取（`id` + `criticality` + `open_type_len`）、消除冗余 `memset(0)` 与 `resolve_aper_type` IR 二次查表 |
| **`M10`** | `vasn-simd` 底层矢量算子与零拷贝位窗口补齐 | **`P1-2`** | `bit_copy`、`batch_*`、`preamble` 6-ISA | 为 `bit_copy` 增加 overlapping vector tail（覆盖 `>64b` 非对齐 `BIT STRING`）；消除 `batch_int`/`BatchStruct`/`BatchBool` 栈清零与二次拷贝；补齐 `preamble::extract_set_indices` 6-ISA SIMD |

> **ARM64 实测计划备忘**：后续需要 ARM64 原生实证时，直接接入 GitHub Actions 原生 `ubuntu-24.04-arm` runner 执行（不重复建设本地 QEMU 计时链路）。

---

## 3. 已完成里程碑索引（`M1–M8-opt`，原始数据归档见 [`docs/perf-ledger.md`](perf-ledger.md)）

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
| **`M7-D`** | `BitReader` `loaded_bits` 不变量 + `avail>=9` 直填 + 无分支 `BumpArena` | `v0.6.0` · `b67beb9` (`v2-#4`) | 删除热路径 `bits_read` 与第二重 `total_bits` 判断（每 `read_bits` `17→10` 指令）、`read_bits_slow` `avail>=9` 主体直填、`BumpArena::alloc_raw` 无分支补码对齐、`BitWriter` 保留内联刷新（对照证实外提破坏 SROA）；`auto` 解码再降 `-4.9%..-18.3%`（Uu 解码首破 `2.01 Gbps`、`endc_anchor_all` 达 `1.64/1.75 Gbps`、`apple_flagship` `Ir -15.1%`），`auto` 整包 BIN 净缩 **`-81.6 KB` (`-4.6%`)** |
| **`M8-opt`** | 展开结构体 `2A/2B/2C/2D` 结构优化 + `fast_ext_enum` 去间接跳表 | `v0.6.0` · `v2-#5` | `2A` 0-bit 可选枚举/NULL 无分支 `AsnOpt::write_flag_at` + 编码 0 代码、`2B` 全可选 `preamble & payload_mask == 0` 快跳、`2C` UPER 局部寄存器位累加单次 `write_bits`（含尾部 `SeqOf` 长度）、`2D` UPER 头+强制前缀单次 `read_bits`/`read_prefix_and_ext_zero_bits`、`fast_ext_enum` 直接 `u16` tag 读写消除间接跳表（`Bim -62.8%/-56.6%`）；`urban_macro_all_auto` 再降 `-7.5%/-7.6%`（`1.37/1.47 Gbps`）、`endc_anchor_lte_rrc_auto` 达 **`2.25/2.41 Gbps`**、`x2ap` 编码达 `5.00× Table`，`auto` 整包 BIN 再缩 **`-45.0 KB` (`-2.67%`)** |
