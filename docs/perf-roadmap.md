# `vasn` 面向真实 4G/5G 业务的性能优化方向与架构议题 (`docs/perf-roadmap.md`)

> **状态**：待架构评审与优先级确认（基于 `v0.3.0` / `112a663` 全量 96 项真实 3GPP 业务基准实测数据整理）。
> **基准语料**：17 条经 Wireshark `tshark 4.2.2` 零错误认证 + `vasn-tracer-cli roundtrip` 比特级一致校验的真实 3GPP 码流（`6 B ~ 1,323 B`，定义见 `benches/corpus/corpus_3gpp.json`）。

---

## 1. 实测全景：真实 4G/5G 大中型业务基准（`AVX2+BMI2`，`Intel Xeon @ 2.00GHz`）

| 协议与消息 | 码流长度 | `Table` Dec / Enc (ns) | `SIMD-First` Dec / Enc (ns) | `Hybrid` Dec / Enc (ns) | `Hybrid` 吞吐 (Gbps) | `SWAR / AVX2` |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: |
| **S1AP `S1SetupRequest`** | 35 B | `536 / 331` | `512 / 323` | `225 / 90` | `1.25 / 3.12` | 0.96× |
| **S1AP `InitialUEMessage`** | 117 B | `1,303 / 927` | `1,158 / 810` | `756 / 549` | `1.24 / 1.70` | 1.05× |
| **S1AP `S1SetupRequest` (>=128B OT)** | 186 B | `1,525 / 1,241` | `1,504 / 1,210` | `490 / 279` | `3.04 / 5.33` | 1.20× |
| **S1AP `InitialContextSetupReq` (6 E-RAB)** | 546 B | `4,325 / 3,412` | `3,695 / 2,878` | `2,294 / 1,630` | `1.90 / 2.68` | 1.05× |
| **S1AP `HandoverRequest` (12 E-RAB + TC)** | 1,148 B | `7,764 / 5,968` | `6,440 / 4,891` | `4,192 / 2,763` | `2.19 / 3.32` | 1.05× |
| **S1AP 6-PDU Mix** | avg 348 B | `2,681 / 2,090` | `2,338 / 1,817` | `1,405 / 961` | `1.98 / 2.89` | 1.05× |
| **LTE `UL-CCCH RRCConnReq`** | 6 B | `299 / 233` | `124 / 83` | `26 / 4.6` (`unrolled`) | `1.86 / 10.56` | 1.01× |
| **LTE `BCCH SIB1`** | 31 B | `2,389 / 2,067` | `2,096 / 1,758` | `949 / 733` | `0.26 / 0.34` | 1.13× |
| **LTE `MeasReport` (8 邻区+CGI)** | 77 B | `4,001 / 2,980` | `3,807 / 3,004` | `2,369 / 1,716` | `0.26 / 0.36` | 1.11× |
| **LTE `UE-EUTRA-Cap` (32 频段)** | 250 B | **`49,943 / 48,181`** | `8,510 / 6,550` | `6,190 / 4,177` | `0.32 / 0.48` | 1.15× |
| **LTE `RRCConnReconfig` (8 DRB/Meas)** | 452 B | `33,692 / 18,104` | `13,997 / 4,359` | `9,635 / 4,152` | `0.38 / 0.87` | 1.18× |
| **NR `UL-CCCH RRCSetupReq`** | 6 B | `163 / 164` | `93 / 80` | `24 / 5.4` (`unrolled`) | `2.00 / 8.89` | 1.03× |
| **NR `BCCH SIB1`** | 75 B | `5,521 / 3,442` | `4,300 / 2,320` | `3,614 / 2,248` | `0.17 / 0.27` | 1.05× |
| **NR `MeasReport` (8 邻区×8 SSB 波束)** | 321 B | `18,544 / 15,590` | `18,486 / 15,601` | **`12,797 / 10,469`** | **`0.20 / 0.25`** | **1.00×** |
| **NR `CellGroupConfig` (10 Bearers+4 SCell)** | 611 B | `67,199 / 20,126` | `50,000 / 11,615` | **`49,826 / 11,804`** | **`0.10 / 0.41`** | **1.00×** |
| **NR `RRCReconfiguration` (+nested MCG)** | 908 B | `14,697 / 11,904` | `10,562 / 8,309` | `9,805 / 8,131` | `0.74 / 0.89` | 1.03× |
| **NR `UE-NR-Capability` (24 Band+64 CA)** | 1,323 B | `81,576 / 59,761` | `73,035 / 50,045` | **`46,641 / 23,114`** | **`0.23 / 0.46`** | **1.06×** |

---

## 2. 候选优化方向（按面向真实业务的 ROI 排序）

### 方向 1（P0 / 架构级突破）：大/稀疏 `OPTIONAL` 子结构 Arena 间接化 + 消除 `AsnOpt<T>` 无条件 `Drop`

- **问题现象与量化证据**：
  - `NR CellGroupConfig`（611 B）解码耗时 **`49.8 µs`（`0.10 Gbps`）**，比编码（`11.8 µs`）慢 **4.22×**；
  - 实测生成结构体体积与 `BumpArena` 实际占用：
    - `nr::CellGroupConfig` = **`26,808 B`**、`nr::SCellConfig` = **`25,088 B`**、`nr::ServingCellConfig` = **`20,696 B`**、`nr::BwpDownlink` = **`5,112 B`**、`nr::BandNr` = **`4,808 B`**、`nr::UeNrCapability` = **`12,472 B`**、`lte::DlDcchMessage` = **`17,648 B`**、`lte::UeEutraCapability` = **`11,288 B`**；
    - 611 B 的 `NR CellGroupConfig` 解码消耗 **`168,456 B`** Arena 内存（**275.7× 内存放大**）；1,323 B 的 `NR UE-NR-Capability` 消耗 **`141,674 B`** Arena（**107.1× 放大**）；
    - `lte_biz_hybrid` 链接后 Top-5 最大符号中出现 **`16,193 B` 的 `core::ptr::drop_glue::<UeEutraCapability>`**。
- **根因分析**：
  1. 3GPP RRC 中 90%+ 的大型 `OPTIONAL` 子结构在现网消息中缺省（`None`），但当前全部按值内联（`Option<SubStruct>` / `AsnOpt<SubStruct>`），导致解码过程在栈与 Arena 之间搬运/清零上百 KB 空内存并击穿 64 KiB L1d Cache；
  2. `codec/vasn-simd/src/rt.rs` 为 `AsnOpt<T>` 无条件实现了 `Drop`，即便生产结构体全部无堆拥有权（`!needs_drop::<T>()`），依然迫使编译器为整棵协议树生成大量递归 `drop_glue` 并破坏 `SliceInitGuard` 零成本析构优化。
- **方案思路**：
  1. **静态体积阈值自动间接化**：编译器对静态估算尺寸超过阈值（例如 `> 64 B` 或 `> 128 B`）的 `OPTIONAL` 复合字段及超大 `CHOICE` 变体，在生成 Rust 结构中使用 `Option<&'a SubStruct>`（仅 8 B，带 Rust niche 优化）；解码存在时再从 `BumpArena` 分配并原地构造，缺省时仅写 8 B 空指针；
  2. **零 `Drop` 保证**：去除 `AsnOpt<T>` 的无条件 `Drop`（借助 `Copy` 约束或编译期 `const { assert!(!core::mem::needs_drop::<T>()) }`），彻底消灭生成代码中的 `drop_glue`。
- **预期收益**：`NR CellGroupConfig` / `UE-NR-Capability` / `LTE Reconfig` 解码提速 **5×~10×**，Arena 内存占用缩减 **20×~30×**，同步显著降低 `.text` 中的 `drop_glue` 与大结构体 `memcpy` 体积。
- **待讨论决策点**：
  - 间接化阈值（如 `64 B` vs `128 B`）与结构体字段 API 风格（`Option<&'a T>` 是否需要统一作用于 `Table` 与 `Unrolled`）；
  - 是否同步对 `CHOICE` 中体积显著失衡的大变体做 `&'a Variant` 间接化（如 `DlDcchMessage`、`ServingCellConfig` 内部的 `setup` 变体）。

---

### 方向 2（P0 / 真实 UPER 吞吐破局）：真实 4G/5G 高频列表批量化 & 深层树展开策略

- **问题现象与量化证据**：
  - `NR MeasurementReport`（321 B，内存放大仅 `7.5×`，**非内存问题**）解码仍高达 **`12.8 µs` (`0.20 Gbps`)**，且 `SIMD-First` 与 `Table` 耗时完全一致（`18.49 µs` vs `18.54 µs`，**1.00× 零加速**）；
  - `LTE UE-EUTRA-Capability`（250 B，含 `32×32 = 1,024` 个 `interFreqNeedForGaps: BOOLEAN`）：`Table` 模式高达 **`49.9 µs` (`0.04 Gbps`)**，每比特耗 ~40 ns；
  - `NR SIB1` (75 B) `Hybrid` 解码 `3.61 µs` (`0.17 Gbps`)、`LTE SIB1` (31 B) `0.95 µs` (`0.26 Gbps`)。
- **根因分析**：
  1. **含 `OPTIONAL` 位图的窄结构列表未向量化**：`ResultsPerSSB-Index`（仅 7 B）因内含 `OPTIONAL` 位图未命中严格定长 `BatchStruct`，68 个波束全部逐字段标量编解码；
  2. **单 `BOOLEAN` / 1-bit 结构体列表未批量化**：`SEQUENCE OF BOOLEAN` 或单 `BOOLEAN` 包装结构（如 LTE `InterFreqBandInfo`）逐元素读 1 bit；
  3. **`hot_depth = 4` 对真实 RRC 过浅 & `Table` 解释器固定开销高**：真实 `DL-DCCH` / `UL-DCCH` / `CellGroupConfig` 嵌套深度常达 8~14 层，超过 4 层后跌回 `Table` 解释器；同时 `Table` 解释器本身每层 `SEQUENCE` 的查表分发开销偏高。
- **方案思路**：
  1. 新增 **`BatchBool`（1-bit 批量展开/压缩）** SIMD 算子，自动识别 `SEQUENCE OF BOOLEAN` 及单 `BOOLEAN` 包装 `SEQUENCE`；
  2. 探索 **“常见全满掩码快路径”半定长 `BatchStruct`**（例如 `ResultsPerSSB-Index` 检测到 `present=1, mask=0b111` 时以 31-bit 单窗口一次性解出 4 字段）；
  3. 审视 `HotPathPass` 传播深度（按节点扇出/容器穿透而不是僵化 4 跳）及 `Table` 解释器热循环精简。
- **预期收益**：`LTE UE-EUTRA-Cap` 再提速 **4×~6×**，`NR MeasReport` 提速 **2×~4×**，`NR/LTE SIB1` 与 `Reconfig` 显著提升。

---

### 方向 3（P0/P1 / 补齐真实业务 SIMD 算子）：6-ISA `preamble::extract_set_indices`、`bit_copy` 向量尾部 & `batch_int` 零双拷贝

- **问题现象与量化证据**：
  - 真实 NR 业务上 `SWAR / AVX2` 仅 **`1.00× ~ 1.06×`**，SIMD 几乎未发挥作用；
  - `simd_preamble_64b` 的 `extract_set_indices` 在 AVX2 下高达 **`336.6 ns`**（仅比 SWAR 快 `1.11×`）——但真实 NR `BandNR`（159 可选字段）与 `PhyParametersCommon`（102 可选字段）均已触发 `sparse=True` 调用此算子；
  - `simd_bit_copy_64b_unaligned`（64 B）耗时 **`49.9 ns` (`10.3 Gbps`)**，AVX2 仅比 SWAR 快 `1.17×`；
  - `mini_batch_32x10b_unrolled` 端到端 `67.6 ns / 85.0 ns` vs 纯内核 `39.0 ns / 35.9 ns`（中间胶水多耗 42%~58%）；
  - `mini_batch_struct_32x24b_simd` 编码 `159.5 ns` 比解码 `117.3 ns` 慢 36%（136B 栈清零 + 8B 重叠写 + 二次 `bit_copy`）。
- **根因分析**：
  1. `codec/vasn-simd/src/ops/preamble.rs` 的 `extract_set_indices` 直接透传标量 `swar::extract_set_indices`；
  2. `codec/vasn-simd/src/ops/bit_copy.rs` 在 63 B 等非 32/64 整倍长度下，后半段全部回落标量 `shift_copy_bytes_swar`；
  3. `codec/vasn-codec-uper/src/primitives.rs` 的 `decode_batch_constrained_u16` / `encode_batch_constrained_u16` 与 `encode_batch_fixed_struct` 在非对齐时未直接透传 `BitReader`/`BitWriter` 切片给 6-ISA 非对齐内核，而是先清零栈缓冲再二次拷贝。
- **方案思路**：
  1. 实现 6-ISA `preamble::extract_set_indices`（AVX2/NEON 256-entry LUT + `vpshufb`/`vtbl`、AVX-512 `vpcompressw`、SVE `compact`）；
  2. 为 `bit_copy` 增加 overlapping vector tail（消除 `< 32B` / `< 64B` 标量尾部回落）；
  3. `BitReader`/`BitWriter` 提供受控直通窗口消除 `batch_int` 与 `BatchStruct` 的中间清零与二次移位拷贝。
- **预期收益**：`preamble` 提速 **4×~8×**，`bit_copy` 提速 **2.5×~3.5×**，`batch_int` 端到端提速 **30%~50%**，`BatchStruct` 编码提速 **35%~50%**。

---

### 方向 4（P1 / 全量协议二进制体积与编译时间治理）：`Table` 模式瘦身与非根类型裁剪

- **问题现象与量化证据**：
  - 全量业务模块链接后体积：`nr_biz_table` `.text = 2.53 MB` + `.rodata = 648 KB`（6,554 符号，`.rlib = 106 MB`）；`lte_biz_table` `.text = 2.02 MB` + `.rodata = 530 KB`（6,120 符号，`.rlib = 94 MB`）；
  - 全量 38 个生成 crate 编一次需要约 7~10 分钟，严重拉长开发与自进化迭代周期；
  - 单函数膨胀：`nr_biz_hybrid::__vasn_decode_slice::<BandNr>` 达 `33.8 KB`、`MimoParametersPerBand::decode` 达 `29.5 KB`、`lte_biz_hybrid::PhysicalConfigDedicated::decode` 达 `33.4 KB`。
- **根因分析**：
  1. 编译器对全部可达内部子类型（5,279 个）无差别生成 `pub fn decode_pdu` / `encode_pdu` 及完整包装函数；
  2. `Table` 模式下仍有大量每类型 Rust 胶水代码、`AsnOpt` `drop_glue` 与按类型单态化的 `__vasn_decode_slice` / `decode_with_key`。
- **方案思路**：
  - 先结合下文 S1 / X2 / Uu 最小业务库体积拆解，按占比从大到小精准裁剪：仅根类型暴露 `decode_pdu`/`encode_pdu`、消除 `drop_glue`、合并 `Table` 解释器分发路径、收口非热 IOC `decode_with_key` 与巨型切片闭包单态化。
- **预期收益**：全量协议 `.text` 体积与编译耗时有望双双缩减 **40%~60%**。

---

### 方向 5（P1 / S1AP 大包 APER 提速 & UPER 短包解码回归修复）

- **问题现象与量化证据**：
  - **S1AP 大包**：`HO-Req 1,148 B` `Hybrid` (`2.19 / 3.32 Gbps`) 落后 `Unrolled` (`3.54 / 5.26 Gbps`) 达 **1.6×**；`s1ap_hybrid` 解码普遍比编码慢 **1.5×~2.5×**；`EnbConfigurationUpdateProtocolIesItemValue::decode_with_key` 单函数达 `11.4 KB`；
  - **UPER 短包解码回归**：`nr_ulccch_6b_unrolled` 解码相对旧基线 `13.8 ns` 退化至 `23.9 ns`（ASM 显示 `decode_pdu` 从内联膨胀至 `1,095 B`、`88 B` 栈帧、`6` 个 callee-saved push），`lte_ulccch_6b_unrolled` 解码 `25.8 ns` vs 编码 `4.55 ns`（**5.67× 落差**）。
- **方案思路**：
  - S1AP：对 `decode_with_key` 冷臂做 `#[cold] #[inline(never)]` 外提 + 优化 `< 128 B` APER OpenType `sub_reader` 快速构造 + 补齐 E-RAB 子项热路径传播；
  - UPER Decode：对称落地 Entry #3 编码侧的 `CHOICE` 冷臂/扩展臂外提，恢复 `BitReader` 零栈帧 SROA。

---

## 3. S1 / X2 / Uu 最小业务编解码库 BIN 体积与成分剖析

> **严格边界定义**：`#![no_std]` `cdylib`（`.so`），`-C panic=abort` + `-Wl,--gc-sections` + `strip --strip-unneeded`，**仅导出各顶层 PDU 的最小 C-ABI 解码/编码入口**（`vasn_decode_*` / `vasn_encode_*`），**0 字节 Rust `std` 污染**。
> - **S1**：`S1AP-PDU`（APER，1,058 类型）
> - **X2**：`X2AP-PDU`（APER，1,635 类型）
> - **LTE-Uu**：8 个标准空口逻辑信道 `BCCH-BCH / BCCH-DL-SCH / DL-CCCH / DL-DCCH / MCCH / PCCH / UL-CCCH / UL-DCCH`（UPER，3,672 类型）
> - **NR-Uu**：8 个标准空口逻辑信道 `BCCH-BCH / BCCH-DL-SCH / DL-CCCH / DL-DCCH / PCCH / UL-CCCH / UL-CCCH1 / UL-DCCH`（UPER，3,344 类型）

### 3.1 总体积与 ELF 段分布（单位：KB）

| 协议与模式 | Stripped `.so` | `.text` | `.rodata` | `.data.rel.ro` | `.rela.dyn` | `.eh_frame` | 其余 ELF |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| **S1 Tier0 (`Table`, `-O3`)** | **1,264.4** | 811.4 | 148.2 | 46.0 | 97.7 | 146.2 | 15.0 |
| **S1 Tier0 (`Table`, `-Os`)** | **1,164.4** | 692.4 | 139.8 | 46.6 | 115.8 | 149.0 | 20.9 |
| **S1 `SIMD-First` (`-O3`)** | **1,265.3** | 814.2 | 147.8 | 45.8 | 97.2 | 145.4 | 14.9 |
| **S1 `Unrolled` (`-O3`)** | **1,543.8** | 1,476.5 | 14.8 | 2.4 | 4.8 | 40.7 | 4.5 |
| **X2 Tier0 (`Table`, `-O3`)** | **1,902.9** | 1,209.4 | 233.7 | 63.5 | 146.0 | 228.5 | 21.8 |
| **X2 Tier0 (`Table`, `-Os`)** | **1,794.5** | 1,064.9 | 225.4 | 64.0 | 175.5 | 233.3 | 31.5 |
| **X2 `SIMD-First` (`-O3`)** | **1,905.7** | 1,213.6 | 232.9 | 63.4 | 145.7 | 228.5 | 21.7 |
| **X2 `Unrolled` (`-O3`)** | **2,605.6** | 2,509.7 | 30.7 | 2.2 | 6.2 | 51.7 | 5.1 |
| **LTE-Uu Tier0 (`Table`, `-O3`)** | **2,771.4** | 1,854.1 | 441.7 | 43.1 | 141.7 | 261.0 | 29.8 |
| **LTE-Uu `SIMD-First` (`-O3`)** | **2,933.5** | 2,061.4 | 418.6 | 43.3 | 127.8 | 257.1 | 25.4 |
| **NR-Uu Tier0 (`Table`, `-O3`)** | **2,437.0** | 1,611.7 | 444.0 | 33.3 | 111.1 | 213.0 | 23.9 |
| **NR-Uu `SIMD-First` (`-O3`)** | **2,588.4** | 1,800.7 | 427.1 | 32.8 | 100.6 | 206.0 | 21.2 |

### 3.2 `.text` 精确成分拆解（Tier 0 `Table` 对比 `SIMD-First` / `Unrolled`）

| 成分类别 | `s1_table` | `s1_unrolled` | `x2_table` | `x2_unrolled` | `lte_uu_table` | `nr_uu_table` |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: |
| **`struct/choice decode + encode`** | 231.3 KB (27.7%) | 11.0 KB (0.8%) | 388.7 KB (30.2%) | 5.1 KB (0.2%) | **1,370.9 KB (70.8%)** | **1,309.3 KB (73.2%)** |
| **`t0_field_thunks` (dec+enc)** | **274.4 KB (32.9%)** | 0 KB | **478.0 KB (37.2%)** | 0 KB | 343.1 KB (17.7%) | 291.6 KB (16.3%) |
| **`ioc_open_type_dispatch`** | **247.0 KB (29.5%)** | **722.1 KB (48.9%)** | **346.4 KB (27.0%)** | **1,276.8 KB (50.7%)** | 0 KB | 0 KB |
| **`slice_decode_monomorph`** | 13.7 KB (1.6%) | **633.8 KB (42.9%)** | 0 KB | **1,133.5 KB (45.0%)** | 65.4 KB (3.4%) | 51.4 KB (2.9%) |
| **`runtime (codec + simd + ir)`** | 63.2 KB (7.6%) | 52.8 KB (3.6%) | 64.0 KB (5.0%) | 50.0 KB (2.0%) | 89.1 KB (4.6%) | 89.2 KB (5.0%) |
| **`drop_glue` (`AsnOpt`)** | 0.7 KB (0.1%) | 0 KB | 2.5 KB (0.2%) | 0 KB | 39.2 KB (2.0%) | 31.3 KB (1.8%) |
| **`c_abi + core/panic`** | 5.5 KB (0.7%) | 56.9 KB (3.9%) | 5.5 KB (0.5%) | 52.4 KB (2.1%) | 27.8 KB (1.4%) | 15.5 KB (0.9%) |

### 3.3 四个决定性的体积解剖结论

1. **Runtime 极小（仅 `63~89 KB`，占 `.text` 的 `2%~7.6%`）**：92%~98% 的 BIN 体积全部来自**生成代码 + 生成表 + 大量小符号引起的链接器元数据**。
2. **为什么 Uu（LTE/NR）在纯 Tier 0 (`Table`) 下 `.text` 仍高达 `1.61 ~ 1.85 MB`？**
   - **因为当前 Tier 0 解释器未覆盖带扩展标记（`ext_count > 0`）的 `SEQUENCE` 和 `CHOICE`！** 而在 LTE/NR RRC 中超过 70% 的巨型结构体（如 `PhysicalConfigDedicated` 36.9 KB、`PuschConfig` 18.6 KB、`PdschConfig` 16.8 KB、`PucchConfig` 14.8 KB）都带 `...` 扩展组，因此在纯 Tier 0 下依然退化为**全展开 Rust 代码**，直接吃掉 **71%~73% 的 `.text`**。
3. **为什么 S1 / X2 在纯 Tier 0 (`Table`) 下 `.text` 仍有 `811 KB / 1.21 MB` 且非 `.text`/`.rodata` 元数据高达 `290 ~ 438 KB`？**
   - **成因 A — `t0_field_thunks` 函数指针跳板（占 `.text` 33%~37%）+ PIE 重定位膨胀**：每个复杂字段生成 2 个独立函数指针跳板（S1 986 个、X2 1,738 个、LTE-Uu 1,598 个、NR-Uu 1,500 个），不仅占 `274~478 KB` `.text`，还把函数指针表塞进 `.data.rel.ro` (`33~64 KB`) 并生成大量 `.rela.dyn` 动态重定位项 (`98~146 KB`) + `.eh_frame` (`146~261 KB`)！
   - **成因 B — S1/X2 `ioc_open_type_dispatch` 未表驱动化**：887 个（S1）/ 1,251 个（X2）`decode_with_key`/`encode_with_key` 仍以生成 `match` 代码存在，占 `.text` **27%~30%**（而在 `Unrolled` 下与单态化 `__vasn_decode_slice` 合计占到 **91.8%~95.7%**！）。
4. **Tier 0 体积极限潜力估算**：
   - 若将 **extensible `SEQUENCE` & `CHOICE` 纳入表解释器**、**用相对索引/字节码替代海量函数指针 thunk（同步消灭 `.data.rel.ro` + `.rela.dyn`）**、**S1/X2 `Table` 态 IOC 分发收口为共享表驱动**、并关闭 `panic=abort` 下的 `.eh_frame`（`-C force-unwind-tables=no`），理论可将最小业务 BIN 体积压缩 **60%~75%**（预估：S1 `1.26 MB -> ~350-450 KB`、X2 `1.90 MB -> ~550-650 KB`、LTE/NR Uu `2.4-2.8 MB -> ~700-950 KB`）。

---

## 4. 推进状态与待优化清单

> **命名统一说明（Plan 1 双轴正交规范）**：全仓代码、CLI、Benchmark 与文档已统一采用 `--unroll=none|auto|all` + `--hot` 正交命名：
> - **Pure Table**（`--unroll none` / `_table`）替代旧 `Tier 0` / `Table`；
> - **Auto-Unroll**（`--unroll auto` / `_auto`）替代旧 `SIMD` / `SIMD-First`；
> - **Hot-Guided**（`--unroll none|auto --hot ...` / `_guided`）替代旧 `Hybrid`；
> - **Full-Unroll**（`--unroll all` / `_full`）替代旧 `Unrolled` / `--unroll-all`。
> 上文 §1–§3 为历史基线快照，保留当时原始列名以便对照。

- **已完成 — Track 3（Pure Table 真·纯表驱动与极限降 BIN，Stage 1 → 3A → 3B）**：
  - 完整数据见 [`docs/tier0-refactor-results.md`](tier0-refactor-results.md)。严格默认 `-O3`（未动编译选项）下，最小 `.so` 体积下降 **-84.1% ~ -87.2%（6.3×–7.8×）**：S1 `201.1 KB`、X2 `273.0 KB`、LTE-Uu `354.4 KB`、NR-Uu `346.2 KB`；`AsnOpt<T>` 已切为 `#[repr(C, u8)]` 零 `Drop` 枚举；Pure Table 在 NR-RRC 上已反超原 `v0.3.0` Hot-Guided（`nr_cell_group_611b` 解码 `21.3 µs` vs 原 `49.8 µs`）。
- **已完成 — Track 4（S1AP/X2AP `KeyedOpenType` 表引擎热路径精修）**：
  - 消除 APER `KeyedOpenType` 编解码中的 `dyn FnMut` 虚调用与未继承尾部 padding 的子 `BitReader` 回退，补齐 `NestedSeq` 直通路径。
- **已完成 — P1/P2/P3 代码模块化拆分 + Plan 1 全局命名统一**：
  - 7 个巨型文件拆分为 46 个职责清晰的子模块（生成代码字节级一致）；全仓 IR (`EmitMode`)、Compiler (`CodegenProfile` / `UnrollPolicy` / `UnrollReason::AUTO`)、CLI (`--unroll none|auto|all`)、Bench (`_table/_auto/_guided/_full`) 与文档完成统一命名。
- **待优化（现阶段暂不做） — 收紧 `unroll = auto`（Auto-Unroll）冷膨胀门控**：
  - **实测依据**：开启 `unroll = auto` 后，大量巨型稀疏 NR-RRC 结构体被自动展开，导致 `nr_uu_auto` 从 `346 KB` 膨胀到 `1,012 KB`，且 **`nr_cell_group_611b` 解码反而从 `21.3 µs` 退化到 `33.5 µs`（+57.5% 负优化）**；而 LTE `UE-EUTRA-Capability` 的 `-70%` 红利主要来自紧凑的 `BatchStruct` / `FixedBitWindow`。
  - **后续方向**：将 Auto-Unroll 的冷门控收敛至高收益紧凑算子（`BatchStruct`、小而密的 `FixedBitWindow`，排除大稀疏结构体），目标在保持 LTE `UE-EUTRA-Capability` 收益的同时将 `lte_uu_auto` / `nr_uu_auto` 从 `~1 MB` 压回 `~450–550 KB`，并消除 `CellGroupConfig` 负优化。
- **待优化（可选） — Unrolled 路径 `MaybeUninit<Self>` 原地写回**：
  - 针对大稀疏结构体在展开路径下按值构造 `Option<T>` 导致 80 KB 栈帧 + 19 轮 4 KB 栈探测的问题，将展开解码改为类似表引擎的 `MaybeUninit<Self>` 原地字段写回。
- **暂缓 / 挂起 — Track 1（大结构体冷扩展 `Option<&'a T>` 外置）**：
  - 按 owner 决策当前挂起，后续针对 `CellGroupConfig` (`26.8 KB`, `275.7×` Arena 放大) 专项优化时重启。



