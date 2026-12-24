# `vasn` 性能优化路线与当前实测全景 (`docs/perf-roadmap.md`)

> **定位**：`vasn` 当前唯一的**活跃性能全景基线与优化路线图**（严格基于 **v2 LTE 现网真实话务基线**，先聚焦纯性能：时延与吞吐，按实测 ROI 排序）。
> **分析方法**：三步自顶向下分析流程见 [`docs/perf-analysis-methodology.md`](perf-analysis-methodology.md)（`evolve.py top` 按 APER / UPER 排 TOP 码流 → `evolve.py inspect` 单条 `callgrind`/`cachegrind`/结构统计 + 双架构 ASM/`llvm-mca` → 跨全量语料归纳结构规律）。
> **口径与翻篇说明**：
> - 主基线与门禁仅测**开箱即用两档**——**`Pure Table`（`--unroll none`）** 与 **`Auto-Unroll`（`--unroll auto`）**（S1AP/X2AP 默认开启 `--flatten-protocol-ie`）；手工 `--hot`（原 `guided`）与 `--unroll all` 不纳入默认性能基线。
> - 早期 v1 17 条手工小样本（含旧 `Hot-Guided` 数据及基于旧样本的推断）已全部翻篇，不再保留在本路线图中；历史迭代原始记录（`M1–M6`，Entries `#0–#11`）完整归档于只增不删的 [`docs/perf-ledger.md`](perf-ledger.md)。未来引入 5G NR 现网话务基线时，将按同一套实测流程独立建表与定位。

---

## 1. 当前性能全景（v2 LTE 现网真实话务，`v0.6.0` + `v2-#1..#7`）

### 1.1 规范基线回放（[`benches/snapshots/baseline.json`](../benches/snapshots/baseline.json)，`AVX2+BMI2`）

> 硬件与隔离环境：`Intel Xeon Platinum 8581C @ 2.10GHz`；分档隔离二进制（`bench_{table,auto}_{swar,avx2}` + `bench_simd_{swar,avx2}`）；**测试与不劣化验收加固**：绑核至独立非 0 号核心 + 关闭 ASLR（`setarch x86_64 -R`）+ 固定 64B 函数对齐（`-C llvm-args=-align-all-functions=6`）+ 丢弃 OS 抢占/KVM `steal` 轮次 + 每场景 `3×7=21` 正反交错汇总 + **强制 `evolve.py ab-gate` 严格单调不劣化验收（12 路 `0.00%` 噪声 `callgrind` 哨兵 + 8 路同核心正反交错 A/B + ASM 栈帧/压栈审计）**。
> 4-ISA 审计：`AVX2+BMI2=2005, NEON=1078, SVE=676, AVX-512=1179`。语料由 [`benches/lte-live-traffic/`](../benches/lte-live-traffic/) 生成（126 条 3GPP Rel-17 码流，`1 B .. 22,041 B`，全部通过全深度往返与 `tshark 4.2.2` 零告警校验）；S1AP/X2AP/UL-DCCH 均执行**真实基站全深度递归解包与零拷贝原地编码**。

| 场景与接口回放 | 均长 | `Pure Table` Dec / Enc | `Auto-Unroll` Dec / Enc | `Table/Auto` Dec / Enc | `Auto` 吞吐 Dec / Enc | `AVX2/SWAR` (`Auto`) | 同核交错 A/B (`v2-#7`) | 实测结论 |
| :--- | ---: | ---: | ---: | :---: | ---: | :---: | ---: | :--- |
| **`urban_macro` · `lte-rrc`** (12-root Uu) | 85.1 B | `586.9 / 517.1 ns` | **`198.0 / 196.9 ns`** | **`2.96× / 2.63×`** | **`3.44 / 3.46 Gbps`** | `1.11× / 1.05×` | **`-37.8% / -33.9%`** | Uu 解/编码双双突破 **`3.44 / 3.46 Gbps`**（`conn_setup` `Ir -58.8%`） |
| **`urban_macro` · `s1ap`** (Flat-IE 深层) | 1,368.4 B | `26.99 / 28.94 µs` | **`7.26 / 5.97 µs`** | **`3.72× / 4.85×`** | **`1.51 / 1.83 Gbps`** | `1.04× / 1.11×` | **`-7.4% / -4.6%`** | 纯 APER 短包 `ue_ctx_rel` `Ir -31.2%/-38.4%`，列表 `-3.6%/-4.2%` |
| **`urban_macro` · `x2ap`** (Flat-IE 深层) | 2,471.0 B | `50.50 / 50.00 µs` | **`12.96 / 9.22 µs`** | **`3.90× / 5.42×`** | **`1.52 / 2.14 Gbps`** | `0.98× / 1.12×` | **`-6.5% / -13.8%`** | X2AP `Bim` 降 `-27.5%/-25.3%`，编码保持 `2.14 Gbps` |
| **`urban_macro` · `all`** (三接口交错) | 658.0 B | `12.01 / 13.42 µs` | **`3.02 / 2.98 µs`** | **`3.98× / 4.51×`** | **`1.75 / 1.77 Gbps`** | `1.17× / 1.04×` | **`-9.5% / -9.2%`** | 三接口混合解/编码达 **`1.75 / 1.77 Gbps`**（SWAR 同步 `-16.2%/-8.7%`） |
| **`high_mobility` · `lte-rrc`** (Uu 切换/重建) | 73.3 B | `730.7 / 678.3 ns` | **`243.4 / 237.8 ns`** | **`3.00× / 2.85×`** | **`2.41 / 2.47 Gbps`** | `1.00× / 0.98×` | **`-38.2% / -35.8%`** | 切换/测量场景 `Auto` 突破 **`2.41 / 2.47 Gbps`**（`IQR 1.3%`） |
| **`high_mobility` · `all`** (高频切换混合) | 751.1 B | `15.15 / 16.37 µs` | **`4.17 / 3.85 µs`** | **`3.63× / 4.26×`** | **`1.44 / 1.56 Gbps`** | `0.95× / 1.01×` | `ab-gate PASS` | Uu 降 `38%`，总耗时大头仍由旗舰 `UE-Cap` 主导（8×3 测得 `-4.9% / -4.3%`） |
| **`endc_anchor` · `lte-rrc`** (EN-DC Uu) | 94.2 B | `640.8 / 599.3 ns` | **`211.7 / 206.7 ns`** | **`3.03× / 2.90×`** | **`3.56 / 3.65 Gbps`** | `1.11× / 1.10×` | **`-44.9% / -39.7%`** | EN-DC Uu 解/编码双双突破 **`3.56 / 3.65 Gbps`** |
| **`endc_anchor` · `all`** (4G EN-DC 锚点) | 798.2 B | `12.97 / 13.55 µs` | **`3.35 / 3.04 µs`** | **`3.87× / 4.46×`** | **`1.91 / 2.10 Gbps`** | `1.09× / 1.12×` | **`-3.7% / -6.4%`** | 三接口混合解/编码突破 **`1.91 / 2.10 Gbps`**（`IQR 3.5%`） |

- **链接后二进制体积基线（`bench_{table,auto}_avx2`，64B 对齐，零 `Clone` 符号，`.text + .rodata` 合计，按 `1,000 B = 1 KB` 精确对齐 `nm` 字节）**：
  - `lte_rrc`（12-root）：`table` **227.2 KB**（`.T` **28.3 KB**，`+0.0%`） / `auto` **1,316.1 KB**（`.T` **1,230.7 KB**，`.R` 缩至 **85.5 KB**，展开 `740 -> 1,220`）
  - `s1ap`（3-root Flat-IE）：`table` **54.4 KB**（`.T` **15.4 KB**，`+0.0%`） / `auto` **162.8 KB**（`.T` **132.0 KB**，展开 `76 -> 106`）
  - `x2ap`（1-root Flat-IE）：`table` **70.1 KB**（`.T` **11.8 KB**，`+0.0%`） / `auto` **273.6 KB**（`.T` **232.0 KB**，展开 `139 -> 216`）
  - 生成代码三协议合计：`table` **351.8 KB (`+0.0 KB / +0.00%`)** / `auto` **1,752.5 KB (`+400.3 KB` / `+29.6%`，以 `1,024 B = 1 KiB` 计 `+391.0 KiB`)**
- **`vasn-simd` 11 项微基准（`AVX2+BMI2 / SWAR`，64B 缓冲区对齐）**：
  - 高收益：`10b_off0` **3.52×/2.65×**、`12b_off0` **3.13×/3.16×**、`16b_off0` **3.39×/2.18×**、`ioc_u16` **3.81×**、`char_str` **13.57×**；
  - 待补齐：`simd_bit_copy_64b_unaligned`（`1.24×`，非对齐尾部回落标量）、`simd_preamble_64b` 索引提取（`1.02×`，仍透传标量 `swar`）。

### 1.2 自顶向下实测瓶颈汇总（`lte_urban_macro`，`v2-#7` `callgrind` 实测）

| 协议与代表码流 | 长度 / 频次 | `v2-#7` `Auto` `Ir` (`Dec / Enc`) | `v2-#7` 相对 `v2-#6` | 剩余主要热点 |
| :--- | ---: | ---: | :---: | :--- |
| **UPER 重型**：`s1ap_init_ctx_setup_apple_flagship` *(`[inner-UPER]`)* | 18,107 B / 11× *(~92% 全局混合 CPU)* | **`1,484,908 / 1,106,658`** | `-0.09% / -0.26%` | ① 短变长 `BIT STRING (ub<=64)` 触发 721 次 `memcpy` PLT（`6.67% Dec / 7.97% Enc`）；② `BandCombinationParametersV1530` 等空可选结构体；③ `batch_bool` 16B 标量循环与栈帧（`3.66% / 4.21%`） |
| **UPER 中包**：`lte_reconfig_init_drb` | 221 B / 45× | **`10,030 / 9,749`** | **`-44.09% / -39.77%`** | `Bim` 降 `-74.2% / -71.0%`；剩余热点为中层大配置结构体（`PhysicalConfigDedicated`）与 `>64b` 非对齐 `copy_bits_unaligned` |
| **UPER 建链/切换**：`lte_conn_setup` / `lte_reconfig_ho` | 81 B / 215 B | **`2,698 / 2,370`** · **`10,292 / 9,590`** | **`-58.8% / -57.4%`** · **`-52.9% / -51.1%`** | 根信封与 `RadioResourceConfigDedicated` / `MacMainConfig` 已全展开 |
| **APER 短包**：`s1ap_ue_ctx_rel_cmd` *(`--outer-only`)* | 26 B / 50× | **`1,854 / 1,295`** | **`-31.23% / -38.39%`** | 顶层 `S1apPdu` + `Cause` 已展开；剩余热点为 `FlatIe` 容器热循环与 `decode_constrained_int` |
| **APER 高频列表**：`s1ap_init_ctx_setup_resp` *(`--outer-only`)* | 71 B / 44× | **`4,269 / 3,378`** | **`-3.63% / -4.20%`** | 外层 `FlatIe` 容器头解码 + `decode_constrained_int` |

---

## 2. 活跃待实施优化路线（严格按 `v2-#7` 后实测 ROI 排序）

| 序号 / 里程碑 | 优化主题 | 优先级 | 覆盖范围 | 核心实测问题与方案 |
| :--- | :--- | :---: | :--- | :--- |
| **候选 1A** | UPER 短变长 `BIT STRING (SIZE(lb..ub), ub<=64)` 寄存器快路径 | **`P0-1`** | 旗舰重包（`6.67% Dec / 7.97% Enc`）、`Table` + `Auto` 双收益、零 BIN 膨胀 | 在 `vasn-codec-uper/src/primitives.rs` 为 `ub <= 64` 变长 `BIT STRING` 走 `read_bits`/`write_bits` 寄存器直读写，消除 `apple_flagship` 每次 721 次 `memcpy` PLT 调用 |
| **候选 4A** | `batch_bool` 16B AVX2/NEON 向量路径 + `>=64` 外提 | **`P0-2`** | 旗舰重包（`3.66% Dec / 4.21% Enc`）、`Table` + `Auto` 双收益、**缩小 BIN** | 替换 `vasn-simd::ops::bit_bool` 内标量 16B 循环并外提大数组分支，消除 1.4 KB / 6 push / 88B 栈帧膨胀 |
| **候选 1B / 4B** | `preamble == 0` 空结构体冷身分离 + `SmallOptLeafStruct` 展开 | **`P1-1`** | `BandCombinationParametersV1530` / `BandParametersV1430` / `IntraBandContiguousCcInfoR12`（`6.9%` Dec） | 在已拆分的 `decide/` + `emit_seq.rs` 上按 `preamble == 0` 外提非空体、减少热路径分支与栈帧 |
| **`M9`** | APER（S1AP/X2AP）`FlatIe` 热路径融合与 `constrained_int` 冷分支拆分 | **`P1-2`** | 外层 S1AP / X2AP 全量 APER 短/中包 | 融合扁平 IE 头读取（`id` + `criticality` + `open_type_len`）、外提 `decode_constrained_int` 冷路径 |
| **`M10`** | `vasn-simd` 底层矢量算子补齐 | **`P2`** | `bit_copy`、`preamble` 6-ISA | 为 `bit_copy` 增加 overlapping vector tail；补齐 `preamble::extract_set_indices` 6-ISA SIMD |

> **ARM64 实测计划备忘**：后续需要 ARM64 原生实证时，直接接入 GitHub Actions 原生 `ubuntu-24.04-arm` runner 执行（不重复建设本地 QEMU 计时链路）。

---

## 3. 已完成里程碑索引（`M1–M8-opt + M7-D-fix + P5/P6`，原始数据归档见 [`docs/perf-ledger.md`](perf-ledger.md)）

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
| **`M7-D-fix` + `ab-gate`** | `BitWriter::bits_free` 零溢出修复 + `BitReader` APER 对齐精简 + 严格单调不劣化门禁 | `v0.6.0` · `01ec9e1` (`v2-#6`) | `BitWriter` 改为 `bits_free` (`1..=64`) 消除 `v2-#4` AVX2+BMI2 跨分支寄存器压栈并将 `write_bits`/`align_to_octet_zero` 压缩至 7–8 / 3 指令；`BitReader::align_to_octet` 与 `read_aligned_u8/u16_be` 去冗余 `remaining_bits()` 及内联 `refill`；新增强制 `evolve.py ab-gate` 12 路确定性 `callgrind` + 同核交错 A/B 门禁 |
| **`P5/P6` (`AutoChoice` + `RootEnvelope`)** | 通用 `CHOICE` 级联与有界 PDU 根信封自动展开（UPER & APER） | `v0.6.0` · `v2-#7` | 新增 `choice_root.rs`（P5 `Unrolled Struct -> CHOICE -> <=6 字段零扩展臂` + APER `FlatIeContainer` 小 `CHOICE`；P6 根 `CHOICE`/1–2 字段根包装 `SEQUENCE` 有界 BFS + 阻断全可选多版本扩展链），`CostModel` 新增 3 个可配开关；`urban_macro_lte_rrc` 突破 **`3.44 / 3.46 Gbps`**、`endc_anchor_lte_rrc` **`3.56 / 3.65 Gbps`**，`lte_reconfig_init_drb` `Ir -44.1%/-39.8%`、`s1ap_ue_ctx_rel` `-31.2%/-38.4%`，`Pure Table` BIN `+0.0 KB`、`Auto` 生成代码 `+391.0 KiB` |
