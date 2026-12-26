# `vasn` 性能优化路线与当前实测全景 (`docs/perf-roadmap.md`)

> **定位**：`vasn` 当前唯一的**活跃性能全景基线与优化路线图**（严格基于 **v2 LTE 现网真实话务基线**，先聚焦纯性能：时延与吞吐，按实测 ROI 排序）。
> **分析方法**：三步自顶向下分析流程见 [`docs/perf-analysis-methodology.md`](perf-analysis-methodology.md)（`evolve.py top` 按 APER / UPER 排 TOP 码流 → `evolve.py inspect` 单条 `callgrind`/`cachegrind`/结构统计 + 双架构 ASM/`llvm-mca` → 跨全量语料归纳结构规律）。
> **口径与翻篇说明**：
> - 主基线与门禁仅测**开箱即用两档**——**`Pure Table`（`--unroll none`）** 与 **`Auto-Unroll`（`--unroll auto`）**（S1AP/X2AP 默认开启 `--flatten-protocol-ie`）；手工 `--hot`（原 `guided`）与 `--unroll all` 不纳入默认性能基线。
> - 早期 v1 17 条手工小样本（含旧 `Hot-Guided` 数据及基于旧样本的推断）已全部翻篇，不再保留在本路线图中；历史迭代原始记录（`M1–M6`，Entries `#0–#11`）完整归档于只增不删的 [`docs/perf-ledger.md`](perf-ledger.md)。未来引入 5G NR 现网话务基线时，将按同一套实测流程独立建表与定位。

---

## 1. 当前性能全景（v2 LTE 现网真实话务，`v0.7.0` + `v2-#9` Compact Arena ABI）

### 1.1 规范全量 A/B 基线（[`benches/snapshots/baseline.json`](../benches/snapshots/baseline.json)，`evolve.py ab`，`AVX2+BMI2` & `SWAR`）

> 硬件与隔离环境：`Intel(R) Xeon(R) CPU @ 2.00GHz`（4 vCPUs，L1d/L1i 64 KiB×2，L2 2 MiB×2，L3 38.5 MiB）；分档隔离二进制（`bench_{table,auto}_{swar,avx2}` + `bench_simd_{swar,avx2}`）；**唯一权威验收口径**：[`benches/evolve.py`](../benches/evolve.py) `ab` 在独立非 0 核心（`pin_cpu=3`）、关闭 ASLR（`setarch x86_64 -R`）、64 B 函数对齐（`-C llvm-args=-align-all-functions=6`）及 KVM `steal` 丢弃下，对**全量 35 项基准**（24 路 LTE 现网话务 + 11 项 `vasn-simd` 微基准 × `AVX2+BMI2` 与 `SWAR`）执行同核正反交错 A/B（`[base, cand]` / `[cand, base]`，`3×5`，单项超 `+2.0%` 时自动 `5×5` 独立背靠背复测），最终报告**固定只出两张表**（表 1 全量性能，表 2 链接 BIN 体积）。
> 4-ISA 审计：`AVX2+BMI2=2015, NEON=1078, SVE=676, AVX-512=1179`（与 `v2-#8` 零回退）。语料由 [`benches/lte-live-traffic/`](../benches/lte-live-traffic/) 生成（126 条 3GPP Rel-17 码流，`1 B .. 22,041 B`，全部通过全深度往返与 `tshark` 零告警校验）；S1AP/X2AP/UL-DCCH 均执行**真实基站全深度递归解包与零拷贝原地编码**。

| 场景与接口回放 | 均长 | `Pure Table` Dec / Enc (`AVX2`, `Δ%` vs `v2-#8`) | `Auto-Unroll` Dec / Enc (`AVX2`, `Δ%` vs `v2-#8`) | `Table/Auto` | `Auto` 吞吐 Dec / Enc | `SWAR` `Auto` `Δ%` | `PeakArena` (`v2-#8 -> v2-#9`) |
| :--- | ---: | ---: | ---: | :---: | ---: | :---: | ---: |
| **`urban_macro` · `lte-rrc`** (12-root Uu) | 85.1 B | `1,313.8 / 1,144.8 ns` (**-4.32% / -9.33%**) | **`396.5 / 359.2 ns`** (**-0.18% / -5.36%**) | `3.31× / 3.19×` | **`1.72 / 1.89 Gbps`** | `-0.66% / -6.28%` | `38.9 -> 10.3 KB` (**3.78×**) |
| **`urban_macro` · `s1ap`** (Flat-IE 深层) | 1,368.4 B | `56.50 / 49.53 µs` (**-9.35% / -11.14%**) | **`10.89 / 9.02 µs`** (**-13.93% / -20.84%**) | `5.19× / 5.49×` | **`1.01 / 1.21 Gbps`** | `-12.74% / -18.86%` | `1,312.6 -> 477.4 KB` (**2.75×**) |
| **`urban_macro` · `x2ap`** (Flat-IE 深层) | 2,471.0 B | `104.82 / 90.62 µs` (**-8.24% / -10.75%**) | **`19.79 / 15.92 µs`** (**-11.26% / -16.98%**) | `5.30× / 5.69×` | **`1.00 / 1.24 Gbps`** | `-11.14% / -16.03%` | `1,294.8 -> 459.6 KB` (**2.82×**) |
| **`urban_macro` · `all`** (三接口交错) | 658.0 B | `28.94 / 25.10 µs` (**-4.80% / -10.09%**) | **`5.47 / 4.59 µs`** (**-12.88% / -21.01%**) | `5.29× / 5.47×` | **`0.96 / 1.15 Gbps`** | `-11.99% / -21.81%` | `1,312.6 -> 477.4 KB` (**2.75×**) |
| **`high_mobility` · `lte-rrc`** (Uu 切换/重建) | 73.3 B | `1,585.9 / 1,408.1 ns` (**-4.09% / -2.37%**) | **`470.9 / 422.0 ns`** (**-0.10% / -8.38%**) | `3.37× / 3.34×` | **`1.25 / 1.39 Gbps`** | `-0.07% / -8.68%` | `38.9 -> 10.3 KB` (**3.78×**) |
| **`high_mobility` · `s1ap`** (Flat-IE 切换) | 1,380.3 B | `58.57 / 51.84 µs` (**-10.49% / -14.33%**) | **`11.14 / 9.23 µs`** (**-13.40% / -22.65%**) | `5.26× / 5.62×` | **`0.99 / 1.20 Gbps`** | `-10.64% / -18.45%` | `1,312.6 -> 477.4 KB` (**2.75×**) |
| **`high_mobility` · `x2ap`** (Flat-IE 切换) | 2,449.7 B | `108.72 / 92.12 µs` (**-5.99% / -10.28%**) | **`19.09 / 16.06 µs`** (**-14.77% / -16.06%**) | `5.70× / 5.74×` | **`1.03 / 1.22 Gbps`** | `-10.04% / -13.61%` | `1,294.8 -> 459.6 KB` (**2.82×**) |
| **`high_mobility` · `all`** (高频切换混合) | 751.1 B | `31.87 / 28.93 µs` (**-12.13% / -15.35%**) | **`6.17 / 5.49 µs`** (**-16.64% / -22.30%**) | `5.17× / 5.27×` | **`0.97 / 1.09 Gbps`** | `-11.02% / -18.62%` | `1,312.6 -> 477.4 KB` (**2.75×**) |
| **`endc_anchor` · `lte-rrc`** (EN-DC Uu) | 94.2 B | `1,360.4 / 1,222.4 ns` (**-1.98% / -0.22%**) | **`424.9 / 389.1 ns`** (`+0.19%` / **-3.58%**) | `3.20× / 3.14×` | **`1.77 / 1.94 Gbps`** | `-0.67% / -4.60%` | `38.9 -> 10.3 KB` (**3.78×**) |
| **`endc_anchor` · `s1ap`** (EN-DC S1AP) | 1,691.9 B | `58.58 / 50.73 µs` (**-9.75% / -12.89%**) | **`11.27 / 9.76 µs`** (**-14.53% / -19.48%**) | `5.20× / 5.20×` | **`1.20 / 1.39 Gbps`** | `-10.52% / -18.39%` | `1,329.2 -> 494.0 KB` (**2.69×**) |
| **`endc_anchor` · `x2ap`** (EN-DC X2AP) | 2,148.0 B | `57.76 / 50.10 µs` (**-8.76% / -12.13%**) | **`11.27 / 9.21 µs`** (**-14.49% / -14.79%**) | `5.12× / 5.44×` | **`1.52 / 1.87 Gbps`** | `-10.64% / -11.63%` | `1,307.8 -> 472.6 KB` (**2.77×**) |
| **`endc_anchor` · `all`** (4G EN-DC 锚点) | 798.2 B | `26.86 / 23.53 µs` (**-7.27% / -13.64%**) | **`5.34 / 4.62 µs`** (**-12.47% / -24.16%**) | `5.03× / 5.10×` | **`1.20 / 1.38 Gbps`** | `-12.26% / -19.96%` | `1,329.2 -> 494.0 KB` (**2.69×**) |

> *注*：绝对延迟因本次宿主机（`Xeon @ 2.00GHz`）低于前序 `v2-#8` 宿主机（`Xeon Platinum 8581C @ 2.10GHz`）不可跨机直比；上表所有 `Δ%` 均由 `evolve.py ab` 在同一宿主机、同一核心正反交错对比干净基线 `8a0bda2`（`v2-#8`）实测得出，完整 35 行原始数据见 [`docs/perf-ledger.md`](perf-ledger.md) Entry `v2-#9`。

- **链接后二进制体积（`evolve.py ab` 表 2，64 B 对齐，`.text + .rodata` 精确字节）**：
  - 生成代码 6 模块（`nm --print-size`，全线缩小）：`lte_rrc_table` **227.0 KB (`-249 B`)** / `lte_rrc_auto` **1,293.9 KB (`-3,554 B`)**；`s1ap_table` **54.2 KB (`-163 B`)** / `s1ap_auto` **160.2 KB (`-2,668 B`)**；`x2ap_table` **70.1 KB (`-51 B`)** / `x2ap_auto` **270.2 KB (`-3,349 B`)**。
  - 生成代码三协议合计：`table` **351.3 KB (`-463 B / -0.13%`)** / `auto` **1,724.3 KB (`-9,571 B / -0.55%`)**。
  - 链接后整包（`size -A`）：`bench_auto_avx2` **2,548.0 KB (`-9,752 B / -0.38%`)**、`bench_auto_swar` **2,545.7 KB (`-8,488 B / -0.33%`)**、`bench_table_avx2` **1,060.9 KB (`+776 B / +0.07%`)**、`bench_table_swar` **1,049.9 KB (`+1,064 B / +0.10%`)**。
- **`vasn-simd` 11 项微基准（`evolve.py ab` 11/11 PASS，64 B 对齐）**：
  - `16b_off0` **`40.36 / 41.28 Gbps`**、`12b_off0` **`26.62 / 26.78 Gbps`**、`10b_off0` **`18.85 / 21.58 Gbps`**、`8b_off0` **`21.70 / 21.17 Gbps`**、`ioc_u16` **`160.94 Gbps`**、`char_str` **`88.37 Gbps`**、`preamble_64b` **`59.26 Gbps`**（mask）；
  - 待补齐：`simd_bit_copy_64b_unaligned`（`11.26 Gbps`，非对齐尾部回落标量）、`simd_preamble_64b` 索引提取（`1.56 Gbps`，仍透传标量 `swar`）。

### 1.2 自顶向下诊断参考（`lte_urban_macro`，`evolve.py inspect` 内部诊断）

> `callgrind` 仅用于 `evolve.py inspect` 定位下一轮热点，不再作为独立验收基线表。`v2-#9` 已通过内联 `SmallBitString{8..64}` 与 Compact Arena ABI 消除大部分短变长 `BIT STRING` 拷贝与重型可选结构体零填充写放大，剩余主要热点：
> - **UPER 重型（`s1ap_init_ctx_setup_apple_flagship` / `x2ap_ho_req_apple_flagship`）**：① `batch_bool` 16 B 标量循环与栈帧膨胀；② `BandCombinationParametersV1430/V1530/R13` 与 `CaMimoParametersDlR13` 剩余循环体压缩；
> - **UPER 中包（`lte_reconfig_init_drb`）**：`>64b` 非对齐 `copy_bits_unaligned` 与深层可选字段分发；
> - **APER 短/中包（`s1ap_ue_ctx_rel_cmd` / `s1ap_init_ctx_setup_resp`）**：外层 `FlatIe` 容器热循环解码与 `decode_constrained_int` 冷分支拆分。

---

## 2. 活跃待实施优化路线（严格按 `v2-#10` 后实测 ROI 与架构清理排序）

| 序号 / 里程碑 | 优化主题 | 优先级 | 覆盖范围 | 核心实测问题与方案 |
| :--- | :--- | :---: | :--- | :--- |
| **重构-1** | 存量优化识别与代码发射器去重收敛 | **`P0-Clean`** | 编译器 Phase 1/2/4 + Table VM 运行时（零生成代码差异、零性能回退） | 合并 Phase 2 重复字段位宽分类器、Phase 4 三份 UPER 打包编码器、Phase 1 重复 SCC 装箱估算与 Table VM `checked`/`trusted` 复制，清理 0 命中死代码 |
| **修复-1** | `SparsePreamble` 剥离 2A `OptUnitFlag` + `finish_uper_pdu` 切 `finish_bytes_fast` | **`P0`** | UPER 能力结构体（17+ 个 `PhyLayerParametersV*` 等）与全量 UPER 编码尾 | 恢复解码侧 SWAR `unpack_flag_run_{4,6,8}`（当前解码 7 次 vs 编码 36 次）并消除 UPER 尾部逐字节 flush |
| **候选 4A+** *(暂缓)* | `batch_bool` `<=8` 叶子 8B SWAR 快路径 + `>8` 外提（含 16B/32B AVX2）+ 去 `#[inline]` 跨 CGU 复制 | **`P1`** | 旗舰重包（`urban_macro_all_auto` 约 `-1.5%..-2.0%`，**缩 BIN `-2.5..-3.0 KB`**） | 94.2% 真实调用 `count <= 8`；原版 4A 仅 `-0.2%`，重构版 4A+ 消除 6 push / 72B 栈帧 / 无条件 `vzeroupper` 与双份 2.45 KB 复制 |
| **`M9`** | APER（S1AP/X2AP）`FlatIe` 热路径融合与 `constrained_int` 冷分支拆分 | **`P1`** | 外层 S1AP / X2AP 全量 APER 短/中包 | 融合扁平 IE 头解码（`id` + `criticality` + `open_type_len`）、外提 `decode_constrained_int` 冷路径 |
| **`M10`** | `vasn-simd` 底层矢量算子补齐 | **`P2`** | `bit_copy`、`preamble` 6-ISA | 为 `bit_copy` 增加 overlapping vector tail；补齐 `preamble::extract_set_indices` 6-ISA SIMD |

> **ARM64 实测计划备忘**：后续需要 ARM64 原生实证时，直接接入 GitHub Actions 原生 `ubuntu-24.04-arm` runner 执行（不重复建设本地 QEMU 计时链路）。

---

## 3. 已完成里程碑索引（`M1–M8-opt + M7-D-fix + P5/P6 + #2A/#2B + v2-#9 + v2-#10`，原始数据归档见 [`docs/perf-ledger.md`](perf-ledger.md)）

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
| **`M7-D-fix` + `ab-gate`** | `BitWriter::bits_free` 零溢出修复 + `BitReader` APER 对齐精简 + 严格单调不劣化门禁 | `v0.6.0` · `01ec9e1` (`v2-#6`) | `BitWriter` 改为 `bits_free` (`1..=64`) 消除 `v2-#4` AVX2+BMI2 跨分支寄存器压栈并将 `write_bits`/`align_to_octet_zero` 压缩至 7–8 / 3 指令；`BitReader::align_to_octet` 与 `read_aligned_u8/u16_be` 去冗余 `remaining_bits()` 及内联 `refill`；引入强制同核交错门禁 |
| **`P5/P6` (`AutoChoice` + `RootEnvelope`)** | 通用 `CHOICE` 级联与有界 PDU 根信封自动展开（UPER & APER） | `v0.7.0` · `19ba13a` (`v2-#7`) | 新增 `choice_root.rs`（P5 `Unrolled Struct -> CHOICE -> <=6 字段零扩展臂` + APER `FlatIeContainer` 小 `CHOICE`；P6 根 `CHOICE`/1–2 字段根包装 `SEQUENCE` 有界 BFS + 阻断全可选多版本扩展链），`CostModel` 新增 3 个可配开关；`urban_macro_lte_rrc` 突破 **`3.44 / 3.46 Gbps`**、`endc_anchor_lte_rrc` **`3.56 / 3.65 Gbps`**，`lte_reconfig_init_drb` `Ir -44.1%/-39.8%`、`s1ap_ue_ctx_rel` `-31.2%/-38.4%`，`Pure Table` BIN `+0.0 KB`、`Auto` 生成代码 `+391.0 KiB` |
| **`#2A + #2B` (`2E` + `NestedLeaf` + `ColdOptOutline` + `RegWindowStruct`)** | UPER `2E` 单次 refill 窗口解码、2 层嵌套叶、冷可选外提与 `SeqOf` 寄存器循环 | `v0.7.0` · `11e5c88` (`v2-#8`) | 新增 `seq_window.rs` / `emit_seq_window.rs`、`BitReader::{refill_for_window,refill_window_slow,snapshot_window,commit_window}`、`BitWriter::write_bits_flush_cold`、`AsnOpt::write_zero_enum_flag_at`（16-bit 写恢复连续标志 SLP 向量化）、`decode/encode_reg_window_struct_slice` 与 `2D/2E` `NonExtEnum` 直接写 `u8` 去跳表；`urban_macro_all` 同核 A/B **`-21.2%/-7.9%`**（`1.90/1.92 Gbps`）、`apple_flagship` `Ir -14.7%/-11.1%`（Mem `-21.5%/-15.1%`），`lte_rrc_auto` BIN **净缩 `-18.7 KB`（`-1.5%` `.text`）** |
| **`Compact Arena ABI` + 统一两表 `evolve.py ab`** | 重型可选子结构按需 Arena 装箱、16B Niche 包装、内联短 `BIT STRING`、`OptUnitFlag` SWAR、双指针 `BumpArena` 与 UPER 表扩展连续扫描 | `v0.8.0` · `8f169bc` (`v2-#9`) | 自底向上 `#[repr(C)]` `>=64B` 可选/扩展复合字段自动装箱 `Option<&'a T>`、`BitSlice`/`OptBitSlice`/`OptSlice`/`OptStr` 16 B 零指针 Niche、`SmallBitString{8..64}`/`OptSmallBitString{8..64}` 寄存器快路径、1 B `OptUnitFlag` + `unpack/pack_flag_run_{4,6,8}`、双指针 `BumpArena`、`root_sorted ++ ext_sorted` + `ext_tail_offset` 单次 `ptr::write_bytes` 零填充、APER 18-bit IE 头融合写、UPER `StructLayoutFlags::{ALL_EXT_BYTE_TAG, CONTIGUOUS_EXT_FIELDS}` 扁平扫描与 `evolve.py ab` 全量 35 项严格两表口径；全量 24 路现网混合回放 `Auto` Dec **`-12.5%..-16.6%`** / Enc **`-21.0%..-24.2%`**、`Table` Dec **`-4.8%..-12.1%`** / Enc **`-10.1%..-15.4%`**，`PeakArena` 压缩 **2.69×–3.78×**，`bench_auto_avx2` BIN 净缩 **`-9,752 B`（`-0.38%`）** |
| **`RegWindowContainer` (`v2-#10`)** | UPER 两级容器窗口传递 + Layer 0 `TableVm`/`2E` 窗口续用 | `Unreleased` · `v2-#10` | 补齐 `TableVm` `SeqOfUnrolledNominalSlice` 叶窗口解码漏接、消除 2E/2C 尾列表断流、新增 `decode/encode_reg_window_struct_slice_in_window` 与 16 B 双寄存器 `RegWinDecodeState` + `RegWindowContainerPlan`（14 个紧凑嵌套容器 + 泛化尾部冷外提）；S1AP/X2AP/All `Auto` AVX2 **Dec `-1.80%..-6.46%` / Enc `-6.49%..-11.28%`**（`endc_anchor_all_auto` 达 **`2.25 / 3.04 Gbps`**）、SWAR **Dec `-2.61%..-4.93%` / Enc `-6.82%..-9.04%`**，`bench_auto_avx2` BIN 仅 **`+80 B`（`+0.00%`）**，35/35 A/B & `scripts/gate.py full` 11/11 PASS |
