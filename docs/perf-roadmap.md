# `vasn` 性能优化主路线 (`docs/perf-roadmap.md`)

> **定位**：`vasn` 唯一的性能全景基线与运行时优化路线图（**严格按真实 4G/5G 业务运行时吞吐与时延 ROI 排序**；纯 BIN 体积与极端微基准统一归入 P2，避免抢占速度主线）。
> **当前基线**：`main`（`cbd56af`，P0-0 全链路零拷贝 + 方向 1 统一 1-bit 6-ISA 算子族：`bit_bool` 4/8/16-lane + `any_opt_u8_present` + 自适应 `#[repr(u8/u16)]` 枚举 + `BatchBool` + `UnitEnumRun` 兄弟尾调用），默认 `-O3`、`AVX2+BMI2`（`Intel Xeon @ 2.00GHz`）。
> **语料范围**：17 条经 Wireshark `tshark 4.2.2` 零错误认证 + `vasn-tracer-cli roundtrip` 比特级一致校验的真实 3GPP 码流（`6 B ~ 1,323 B`，定义见 `benches/corpus/corpus_3gpp.json`）。
> **模式命名**：全仓统一正交参数 `--unroll=none|auto|all` + `--hot`（**Pure Table** / **Auto-Unroll** / **Hot-Guided** / **Full-Unroll**）。详细实验台账见 [`docs/perf-ledger.md`](perf-ledger.md)。

---

## 1. 当前性能全景（AVX2 中位数，零拷贝 `decode_pdu -> &mut Self`）

> 全 17 条真实 3GPP 码流已 **100% 满足严格单调性 `Pure Table ≥ Auto-Unroll ≥ Hot-Guided`**；`bench_avx2` 全部解码函数中 **0 个函数栈帧 ≥ 512 B**（最大栈帧 `440 B`，原 `81,920 B`）。方向 1 + `cbd56af` 修复落地后，`LTE UE-EUTRA-Cap` 提速 **4.13×–6.31×**（`Guided` 解码 `1.47 Gbps`、`AVX2/SWAR = 1.25×`），`NR UE-NR-Capability` `Pure Table` 解码 **-6.6%**、`Auto` 编码 **-7.8%**（`AVX2/SWAR = 1.14×–1.15×`），`NR MeasReport` `Guided` 编码 **-6.0%**（`AVX2/SWAR = 1.26×`），`NR/LTE Pure Table` `.rlib` 再缩减 **-11.4 / -7.2 KB**。

### 1.1 真实 4G/5G 业务编解码时延、吞吐与 SIMD 利用率

| 协议与消息 | 长度 | `Pure Table` Dec / Enc (ns) | `Auto-Unroll` Dec / Enc (ns) | `Hot-Guided` Dec / Enc (ns) | `Guided` 吞吐 Dec / Enc (Gbps) | `Auto` Dec 单位成本 | `AVX2/SWAR` | 核心诊断 / 瓶颈定位 |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | :--- |
| **S1AP `S1SetupRequest` (标准 / Flat)** | 35 B | `728 / 506` · **490 / 390** | `731 / 503` · **483 / 374** | `233 / 89` | `1.20 / 3.15` | `20.9 ns/B` | `1.01×` | Flat 表模式提速 **1.55× / 1.31×**；`S1apPdu` 仅 `40 B` |
| **S1AP `InitialUEMessage` (标准 / Flat)** | 117 B | `1,185 / 904` · **726 / 652** | `1,183 / 870` · **737 / 670** | `610 / 437` | `1.53 / 2.14` | `10.1 ns/B` | `1.05×` | Flat 提速 **1.96× / 2.11×**；Flat 尚未与 `--hot` 展开叠加（**P1-1**） |
| **S1AP `InitialContextSetupReq` (标准 / Flat)** | 546 B | `4,142 / 3,469` · **3,491 / 3,046** | `3,924 / 3,291` · **3,296 / 2,845** | `2,476 / 1,969` | `1.76 / 2.22` | `7.2 ns/B` | `1.02×` | 非 Flat `Full` 已达 `1,449 / 1,063 ns`（`3.02 / 4.11 Gbps`），Flat+Hot 潜力大（**P1-1**） |
| **S1AP `HandoverRequest` (标准 / Flat)** | 1,148 B | `6,836 / 5,606` · **5,830 / 4,876** | `6,411 / 5,203` · **5,508 / 4,469** | `4,317 / 3,275` | `2.13 / 2.80` | `5.6 ns/B` | `1.01×` | 非 Flat `Full` 达 `2,572 / 1,704 ns`（`3.57 / 5.39 Gbps`）（**P1-1**） |
| **LTE `UE-EUTRA-Cap` (24 频段矩阵)** | 250 B | **`4,233 / 3,477`** *(5.55×/6.31×)* | **`3,364 / 2,733`** *(2.07×/2.20×)* | **`1,361 / 874`** *(4.13×/4.93×)* | **`1.47 / 2.29`** | **`13.5 ns/B`** | **`1.25×`** | **方向 1 已攻克**：6-ISA `BatchBool` + `#[repr(u8)]` + `UnitEnumRun` |
| **NR `RRCReconfiguration`** | 908 B | `7,600 / 5,541` | `6,093 / 4,412` | `5,717 / 4,256` | `1.27 / 1.71` | `6.7 ns/B` | `1.06–1.12×` | 对照标杆（编码再降 **-2.7% ~ -4.2%**） |
| **NR `UE-NR-Capability` (24 Band+16 CA)** | 1,323 B | **`45,573 / 36,120`** | **`38,680 / 28,384`** | **`23,252 / 18,276`** | **`0.46 / 0.58`** | **`29.2 ns/B`** | **`1.07–1.15×`** | **P0-1 头号瓶颈**：24×`BandNr`(145 扩展) 零化/扫描风暴；`UnitEnumRun`+`any_opt_u8_present` 已使 Table Dec **-6.6%**、Auto Enc **-7.8%** |
| **NR `CellGroupConfig` (6 Bearer+2 SCell)** | 611 B | `19,285 / 14,537` | **`12,265 / 8,825`** | **`11,650 / 8,293`** | **`0.42 / 0.59`** | **`20.1 ns/B`** | `1.05–1.12×` | **P0-1 瓶颈**：`34.8 KB` 稀疏巨型结构体（~170 KB Arena），90%+ 字段缺省导致 L1d 抖动 |
| **NR `MeasReport` (12 邻区×4 SSB)** | 321 B | `9,657 / 7,247` | **`9,217 / 7,267`** | **`7,275 / 4,363`** | **`0.35 / 0.59`** | **`28.7 ns/B`** | **`1.15–1.26×`** | **P0-2 瓶颈**：68 个 `ResultsPerSSB-Index`（7 B，含 `OPTIONAL` 位图）未命中 `BatchStruct` |
| **NR `SIB1`** | 75 B | `2,598 / 2,124` | `2,109 / 1,600` | `1,971 / 1,463` | `0.30 / 0.41` | `28.1 ns/B` | `1.01–1.06×` | 深度小字段组合，受 P0-1 扩展区整块零化/稀疏跳扫拉动 |
| **LTE `RRCConnReconfig` (8 DRB)** | 452 B | `11,744 / 9,295` | `6,698 / 5,001` | `6,236 / 4,846` | `0.58 / 0.75` | `14.8 ns/B` | `1.01–1.09×` | 受 P0-1 稀疏大结构（`PhysicalConfigDedicated` 96 字段）拉动 |
| **LTE `MeasReport` (8 邻区+CGI)** | 77 B | `3,280 / 2,569` | `3,189 / 2,495` | `1,904 / 1,407` | `0.32 / 0.44` | `41.4 ns/B` | `1.01–1.07×` | 受 P0-1/P0-2 稀疏可选位图与列表拉动 |
| **LTE `SIB1`** | 31 B | `1,515 / 1,146` | `1,424 / 1,077` | `734 / 582` | `0.34 / 0.43` | `45.9 ns/B` | `1.01–1.10×` | 小包结构化路径 |
| **NR / LTE `UL-CCCH`** | 6 B | `124 / 87` · `183 / 110` | `104 / 65` · `116 / 72` | `24.7 / 4.4` · `31.8 / 4.6` *(Full)* | `1.94 / 10.86` *(NR)* | `17.3 / 19.3 ns/B` | `1.00–1.16×` | 编码已达 `10.4–10.9 Gbps`；短包解码冷臂外提归入 P2-2 |

> **关键发现**：方向 1 + `cbd56af` 修复已把 `LTE UE-EUTRA-Cap`（`1.25×`）、`NR MeasReport`（`1.15×–1.26×`）、`NR UE-NR-Capability`（`1.07×–1.15×`）的 `AVX2/SWAR` 全面拉升；但 NR `UE-NR-Capability` / `CellGroupConfig` / `MeasReport` 的总时延仍受限于 **P0-1（大稀疏扩展零化/扫描风暴）** 与 **P0-2（半定长 `BatchStruct` + 零拷贝位窗口）**。

### 1.2 最小业务库 BIN 体积参考（`#![no_std]` stripped `.so`，`-O3` + `panic=abort`；rlib 净变参考）

| 协议库 | `Pure Table` (`--unroll none`) | `.text` / `.rodata` | `Auto-Unroll` (`--unroll auto`) | 状态说明 |
| :--- | ---: | ---: | ---: | :--- |
| **`s1` (`S1AP-PDU`, 1,058 types)** | **226.8 KiB** | `134.3 / 64.3 KiB` | **234.7 KiB** | `flat_ie` 未启用时 100% dead-strip；开 `--flatten-protocol-ie` 后 `.rodata` 再降 **-24.7%** |
| **`lte_uu` (8 逻辑信道, 3,672 types)** | **~345 KiB** *(rlib -7.2 KB)* | `~150 / ~159 KiB` | **~920 KiB** *(rlib -6.4 KB)* | 方向 1 净缩减 `lte_biz_table` `.text -2.5 KB` + `.rodata -4.7 KB` |
| **`nr_uu` (8 逻辑信道, 3,344 types)** | **~332 KiB** *(rlib -11.4 KB)* | `~149 / ~147 KiB` | **~877 KiB** *(rlib -11.0 KB)* | 方向 1 净缩减 `nr_biz_table` `.text -2.7 KB` + `.rodata -8.6 KB` |

---

## 2. 活跃性能优化路线（按真实业务速度 ROI 排序）

### P0-1：大稀疏 & 多扩展结构体零化/扫描风暴根治
- **痛点（实测证据）**：
  1. **无效扩展零化与扫描风暴**：NR `BandNr` 含 14 根可选 + **145 个 R16/R17 扩展字段**，`PhyParametersCommon` 含 **102 个可选字段**，LTE `PhysicalConfigDedicated` 含 **96 个字段**。即使线上 `has_extensions == 0`（仅 1 bit），当前解码仍对 145 个字段逐个跨页写 `write_none_at`，编码仍跨多 KB 读取 145 次 `is_some()` 才确认无扩展；24 个 `BandNr` 连续落 Arena 直接刷爆 L1d/L2 缓存行。
  2. **表引擎稀疏跳扫与大扩展零化**：虽然 0-bit `ENUMERATED { supported }` + `UnitEnumRun`（261 个 NR 连续段 / 211 个 LTE 连续段）已在 `3be36d5` 落地，但非 `UnitEnumRun` 的扩展区仍逐字段写 `0u8` / 逐字段判空，且 `preamble <= 64` 的混合必选+可选结构尚未引入 `leading_zeros` 稀疏跳扫。
- **分层推进方案**：
  - **P0-1A（零 API 变更，立即可落地）**：
    1. **连续扩展区整块零化与 SIMD 判空**：当 `has_extensions == 0` 时对尾部连续扩展区做单次 `write_bytes(0)` 替代上百次散写；编码侧对大扩展区做 64-bit / SIMD 批量非零探测；
    2. **表引擎混合稀疏位图跳扫**：对 `preamble <= 64` 混合必选+可选结构引入位图段跳过，减少全字段标量分支。
  - **P0-1B（结构性大收益，可配置 opt-in）**：
    - 复用已在 APER L3 验证的 **`Option<&'a FooExt<'a>>`** / 大稀疏可选子结构 `Option<&'a T>`（由编译选项/阈值控制，默认不破坏既有类型布局）：扩展全空时 **0 字节 Arena 分配、0 次散写、编码 1 条指针判空指令替代 145 次跨页读**，将 `BandNr` / `CellGroupConfig` 内存占用压缩 5×–10×。
- **预期收益**：`NR UE-NR-Capability` 提速 **1.8×–3.5×**，`NR CellGroupConfig` / `LTE Reconfig` 提速 **1.4×–2.5×**，`Pure Table` 与 `Auto-Unroll` 双受益。

### P0-2：半定长 `BatchStruct` + 零拷贝 `BitReader`/`BitWriter` 位窗口 + `bit_copy` 矢量尾部（方向 2）
- **痛点**：
  1. `NR MeasReport`（`9.6 µs` Auto / `7.2 µs` Guided）中的 68 个 `ResultsPerSSB-Index`（7 B，含 `OPTIONAL` 位图）未命中定长 `BatchStruct`，全程标量循环；
  2. [`vasn-simd/src/ops/bit_copy.rs`](../codec/vasn-simd/src/ops/bit_copy.rs) 非 32/64 B 整倍尾部全回落标量（64 B 非对齐拷贝 AVX2 仅比 SWAR 快 `1.14×`）；
  3. [`vasn-codec-uper/src/primitives.rs`](../codec/vasn-codec-uper/src/primitives.rs) 中 `batch_int` / `BatchStruct` / `BatchBool` 非对齐场景存在栈清零与二次拷贝胶水（占 35%–58% 耗时）。
- **方案**：
  1. 新增 **“常见全满掩码快路径”半定长 `BatchStruct`**（例如 `ResultsPerSSB-Index` 检测到 `present=1, mask=0b111` 时以 31-bit 单窗口一次解出 4 字段，其余掩码回落标准路径）；
  2. 为 `bit_copy` 增加 overlapping vector tail（消除非对齐尾部标量回退）；
  3. 为 `BitReader`/`BitWriter` 增加受控零拷贝直通窗口，消除 `batch_int` / `BatchBool` / `BatchStruct` 的栈清零与二次拷贝。
- **预期收益**：`NR MeasReport` 提速 **2×–4×**，`bit_copy` **2.5×–3.5×**，`batch_int`/`BatchStruct`/`BatchBool` 端到端 **+30%–50%**。

### P1-1：S1AP 热点扁平消息展开（`--flatten-protocol-ie` + `--hot` 叠加）
- **痛点**：当前 `--flatten-protocol-ie` 仅走表引擎，虽然已比标准表模式快 `1.1×–2.1×`，但对比非扁平 `Full` 仍有 `1.7×–2.3×` 落差（`HandoverRequest` `5.8 µs` vs `2.6 µs`、`InitialContextSetupReq` `3.5 µs` vs `1.45 µs`）。
- **方案**：支持 `--hot` 与 `--flatten-protocol-ie` 叠加，对热点扁平消息（`InitialUEMessage` / `InitialContextSetupReq` / `HandoverRequest` 等）生成专用展开代码，并把 `--flatten-protocol-ie` 纳入 `benches/evolve.py` 标准基准矩阵。
- **预期收益**：S1AP 核心业务兼具零协议壳体与零表解释开销，吞吐突破 **`4–6+ Gbps`**。

### P1-2：补齐 `preamble::extract_set_indices` 6-ISA 底层 SIMD 实现
- **痛点**：[`vasn-simd/src/ops/preamble.rs`](../codec/vasn-simd/src/ops/preamble.rs) 的 `extract_set_indices` 仍透传标量 `swar`（64 B 耗时 `329 ns`）。
- **方案**：补全 AVX2/NEON LUT + `vpshufb`/`vtbl`、AVX-512 `vpcompressw`、SVE `compact` 实现（服务超大位图场景与微基准完整性；注：真实 NR/LTE RRC 中 `preamble_bits > 64` 为 0 个结构体，故排在 P0 之后）。
- **预期收益**：`simd_preamble_64b` 编码/索引提取 **4×–8×**。

### P2：非关键优化（BIN 体积精修 & 极端微基准，按需实施）
- **P2-1：`unroll = auto` 冷展开门控收紧（仅 BIN 体积 / 编译速度优化）**：当前 `Pure Table` 已压缩至 `227–343 KiB` 且 `Auto` 全面提速无倒挂；后续若需把 `lte_uu_auto` / `nr_uu_auto`（`~880–920 KiB`）进一步压向 `~450–550 KiB`，可单独收紧冷结构体自动展开阈值。
- **P2-2：UPER 6 B 短包 `UL-CCCH` 解码 `CHOICE` 冷臂外提**：对称补齐编码侧已有的冷臂外提，消除 `25.4 ns` vs `4.4 ns` 落差（仅面向极致 RACH 亚 15 ns 场景）。

---

## 3. 已落地重大性能里程碑归档（`v0.3.0` → `v0.5.0-dev`）

- **Phase 5 Tracks A–D (`v0.1.0–v0.3.0`)**：`encode_open_type_dyn` 去闭包膨胀（`.text` -78%）、UPER `BitWriter` 零栈帧 SROA（`UL-CCCH` 编码达 `10.8 Gbps`）、6-ISA `k=10/12` 向量化与非对齐 pre-shift/post-splice、消除双次 IOC 查找与 O(1) `load_refill_word`（详见 [`docs/perf-ledger.md`](perf-ledger.md) Entries #0–#5）。
- **True Pure Table Engine & Fast Table VM (`Stage 1 → 3B`)**：统一表引擎支持扩展组 `[[ ... ]]`、`CHOICE`、`KeyedOpenType`、`FastExtEnum`、零 `Drop` `AsnOpt<T>`、裁剪 IR、零重定位自定义分派、内联微操作、`BitWindowRun`、`SeqOfTableStruct`、`BatchConstrainedInt`。最小 `.so` 降幅 **-84.4% ~ -87.2%（6.4×–7.8×）**（`s1`: `1,452 → 227 KiB`，`lte_uu`: `2,690 → 352 KiB`，`nr_uu`: `2,718 → 344 KiB`）。
- **3GPP ProtocolIE 扁平化 (`v0.4.0`)**：`--flatten-protocol-ie` 全自动覆盖 L1/L2/L3/顶层信封，S1AP/X2AP/NGAP 残余 `ProtocolExtensionField*` 与 `APER_IOC_TABLES` 全部归零，S1AP 实测提速 **1.11×–2.11×**，`.rodata` 再降 **24.7%**。
- **P0-0 全链路零拷贝原地解码 + 单一零拷贝 API + CGU 去重 (`6c7f667`)**：全链路改写为 `__decode_into(dst: *mut Self)` 并统一公开入口为 `decode_pdu -> Result<&'a mut Self, CodecError>`；1,779 个解码函数中 `栈帧 ≥ 512 B` 归零（最大 `81,920 B → 440 B`）；根治全部展开倒挂（`NR CellGroupConfig` **3.71×**、`LTE Reconfig` **2.00×**、`NR UE-Cap` **1.58×**）；`lte_uu_auto` / `nr_uu_auto` 体积再降 **-11.3% / -12.3%**；消除 `fields_fast` 跨 CGU 3×–4× 复制（`23.2 KB → 7.1 KB`）及 `flat_ie` 未启用时 100% dead-strip（`-79 KB`）。
- **方向 1：统一 1-bit 6-ISA 算子族（`bit_bool` + 自适应 `#[repr(u8/u16)]` 枚举 + `BatchBool` + `UnitEnumRun`）（`2fdeb30` + `3be36d5` + `cbd56af`）**：
  - 新增 6-ISA `vasn_simd::ops::bit_bool`（`SWAR`/`SSE4.2`/`AVX2`/`AVX-512`/`NEON`/`SVE` 5 个 1-bit↔u8/AsnOpt 向量内核，含 `any_opt_u8_present` 存在性探测、`AVX2` 16/8/4-lane、`SSE4.2` 8/4-lane 与 **ARM `NEON` 128-bit Q + 64-bit D 寄存器多宽度级联**，并全量 `#[inline(always)]` 消除跨 crate `PLT32` 调用）；非可扩展 `ENUMERATED` 自适应收紧至 `#[repr(u8/u16)]` 并特化 0-bit 单值枚举快捷路径；
  - `BatchBool`（表引擎 + 展开路径双接入，自动识别 `BOOLEAN` 与单 `BOOLEAN` 包装 `SEQUENCE`）：`LTE UE-EUTRA-Cap` 提速 **5.55× / 6.31×**（Pure Table `23,476→4,233 / 21,939→3,477 ns`）、**4.13× / 4.93×**（Guided `5,615→1,361 / 4,311→874 ns`，解码 `1.47 Gbps`，`AVX2/SWAR = 1.25×`），`LTE Biz Mix` Table **1.87× / 2.04×**；
  - `UnitEnumRun`（根结构体 + `[[ ... ]]` 扩展组内 `min_run=4 / max_run=64` 连续 `OPTIONAL` 单值枚举折叠，表引擎顶部单分支 `#[cold]` 兄弟尾调用彻底消除普通结构体 `encode_struct_from_trusted` 的栈溢出与分支开销）：`nr_biz_table` `.rlib` 再缩减 **-11.4 KB**（`.rodata -8.6 KB`）、`lte_biz_table` **-7.2 KB**，`NR UE-Cap` Table 解码 **-6.6%**、Auto 编码 **-7.8%**（`AVX2/SWAR = 1.14×–1.15×`），`NR MeasReport` Guided 编码 **-6.0%**（`AVX2/SWAR = 1.26×`）。
