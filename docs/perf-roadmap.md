# `vasn` 性能优化主路线 (`docs/perf-roadmap.md`)

> **定位**：`vasn` 唯一的性能全景基线与运行时优化路线图（**严格按真实 4G/5G 业务运行时吞吐与时延 ROI 排序**；纯 BIN 体积与极端微基准统一归入 P2，避免抢占速度主线）。
> **当前基线**：`main`（`6c7f667`，P0-0 全链路零拷贝 `__decode_into` + 单一 `decode_pdu -> Result<&'a mut Self>` + 表引擎 CGU 去重 & `flat_ie` dead-strip），默认 `-O3`、`AVX2+BMI2`（`Intel Xeon @ 2.00GHz`）。
> **语料范围**：17 条经 Wireshark `tshark 4.2.2` 零错误认证 + `vasn-tracer-cli roundtrip` 比特级一致校验的真实 3GPP 码流（`6 B ~ 1,323 B`，定义见 `benches/corpus/corpus_3gpp.json`）。
> **模式命名**：全仓统一正交参数 `--unroll=none|auto|all` + `--hot`（**Pure Table** / **Auto-Unroll** / **Hot-Guided** / **Full-Unroll**）。详细实验台账见 [`docs/perf-ledger.md`](perf-ledger.md)。

---

## 1. 当前性能全景（AVX2 中位数，零拷贝 `decode_pdu -> &mut Self`）

> 全 17 条真实 3GPP 码流已 **100% 满足严格单调性 `Pure Table ≥ Auto-Unroll ≥ Hot-Guided`**；`bench_avx2` 全部 1,779 个解码函数中 **0 个函数栈帧 ≥ 512 B**（最大栈帧 `440 B`，原 `81,920 B`）。

### 1.1 真实 4G/5G 业务编解码时延、吞吐与 SIMD 利用率

| 协议与消息 | 长度 | `Pure Table` Dec / Enc (ns) | `Auto-Unroll` Dec / Enc (ns) | `Hot-Guided` Dec / Enc (ns) | `Guided` 吞吐 Dec / Enc (Gbps) | `Auto` Dec 单位成本 | `AVX2/SWAR` | 核心诊断 / 瓶颈定位 |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | :--- |
| **S1AP `S1SetupRequest` (标准 / Flat)** | 35 B | `738 / 537` · **490 / 390** | `717 / 507` · **483 / 374** | `226 / 91` | `1.24 / 3.09` | `20.5 ns/B` | `1.01×` | Flat 表模式提速 **1.55× / 1.31×**；`S1apPdu` 仅 `40 B` |
| **S1AP `InitialUEMessage` (标准 / Flat)** | 117 B | `1,185 / 904` · **726 / 652** | `1,188 / 903` · **737 / 670** | `600 / 431` | `1.56 / 2.17` | `10.2 ns/B` | `1.05×` | Flat 提速 **1.96× / 2.11×**；Flat 尚未与 `--hot` 展开叠加（**P1-1**） |
| **S1AP `InitialContextSetupReq` (标准 / Flat)** | 546 B | `4,142 / 3,469` · **3,491 / 3,046** | `3,924 / 3,291` · **3,296 / 2,845** | `2,406 / 1,934` | `1.82 / 2.26` | `7.2 ns/B` | `1.02×` | 非 Flat `Full` 已达 `1,449 / 1,063 ns`（`3.02 / 4.11 Gbps`），Flat+Hot 潜力大（**P1-1**） |
| **S1AP `HandoverRequest` (标准 / Flat)** | 1,148 B | `6,836 / 5,606` · **5,830 / 4,876** | `6,411 / 5,203` · **5,508 / 4,469** | `4,282 / 3,248` | `2.14 / 2.83` | `5.6 ns/B` | `1.01×` | 非 Flat `Full` 达 `2,572 / 1,704 ns`（`3.57 / 5.39 Gbps`）（**P1-1**） |
| **NR `RRCReconfiguration`** | 908 B | `7,544 / 5,706` | `6,117 / 4,533` | `5,751 / 4,442` | `1.26 / 1.64` | `6.7 ns/B` | `1.03×` | 对照标杆（内含透明 `OCTET STRING` 载荷，结构化解析快） |
| **NR `UE-NR-Capability` (24 Band+16 CA)** | 1,323 B | `48,788 / 36,274` | **`40,092 / 30,791`** | **`23,343 / 17,919`** | **`0.45 / 0.59`** | **`30.3 ns/B`** | `1.02–1.06×` | **P0-1 头号瓶颈**：24×`BandNr`(145 扩展) 零化/扫描风暴 + ~50% 0-bit enum + `PhyParametersCommon`(102 字段) |
| **NR `CellGroupConfig` (6 Bearer+2 SCell)** | 611 B | `18,978 / 14,561` | **`12,429 / 9,005`** | **`11,693 / 8,617`** | **`0.42 / 0.57`** | **`20.3 ns/B`** | `1.03–1.06×` | **P0-1 瓶颈**：`34.8 KB` 稀疏巨型结构体（~170 KB Arena），90%+ 字段缺省导致 L1d 抖动 |
| **NR `MeasReport` (12 邻区×4 SSB)** | 321 B | `9,359 / 7,412` | **`9,363 / 7,423`** | `7,629 / 4,642` | **`0.34 / 0.55`** | **`29.2 ns/B`** | `1.11×` | **P0-2 瓶颈**：68 个 `ResultsPerSSB-Index`（7 B，含 `OPTIONAL` 位图）未命中 `BatchStruct` |
| **NR `SIB1`** | 75 B | `2,588 / 2,014` | `2,041 / 1,550` | `1,945 / 1,465` | `0.31 / 0.41` | `27.2 ns/B` | `1.04×` | 深度小字段组合，受 P0-1 0-bit enum + 扩展快路径拉动 |
| **LTE `UE-EUTRA-Cap` (24 频段矩阵)** | 250 B | **`23,476 / 21,939`** | `6,966 / 6,004` | `5,615 / 4,311` | **`0.36 / 0.46`** | **`27.9 ns/B`** | `1.04–1.05×` | **P0-2 瓶颈**：`24×24`（现网最高 `32×32`）`BOOLEAN` 包装列表，缺 `BatchBool`（表模式 `93.9 ns/B`） |
| **LTE `RRCConnReconfig` (8 DRB)** | 452 B | `11,938 / 9,615` | `6,521 / 5,117` | `6,083 / 4,953` | `0.59 / 0.73` | `14.4 ns/B` | `1.03–1.04×` | 受 P0-1 稀疏大结构（`PhysicalConfigDedicated` 96 字段）+ 0-bit enum 拉动 |
| **LTE `MeasReport` (8 邻区+CGI)** | 77 B | `3,273 / 2,560` | `3,190 / 2,512` | `1,900 / 1,442` | `0.32 / 0.43` | `41.4 ns/B` | `1.00–1.02×` | 受 P0-1/P0-2 稀疏可选位图与列表拉动 |
| **LTE `SIB1`** | 31 B | `1,500 / 1,142` | `1,473 / 1,068` | `737 / 574` | `0.34 / 0.43` | `47.5 ns/B` | `0.99–1.01×` | 小包结构化路径 |
| **NR / LTE `UL-CCCH`** | 6 B | `130 / 90` · `198 / 118` | `107 / 68` · `119 / 76` | `26.3 / 4.4` · `34.6 / 5.0` *(Full)* | `1.83 / 10.84` *(NR)* | `17.8 / 19.8 ns/B` | `1.00–1.16×` | 编码已达 `~10 Gbps`；短包解码冷臂外提归入 P2-2 |

> **关键发现**：微基准中 6-ISA SIMD 已跑出 `2.5×–16.8×` 加速（`batch_int` `18–42 Gbps`、`char_str` `102 Gbps`、`ioc_u16` `117 Gbps`），但 **17 条真实业务码流上 `AVX2/SWAR` 仅 `1.00×–1.11×`**——说明真实业务热点仍被“大稀疏扩展内存访问、0-bit 枚举标量分支、列表逐项循环、表引擎大位图标量扫描”主导，而真正面向 3GPP 业务形态的向量化与内存布局优化尚未打透。

### 1.2 最小业务库 BIN 体积参考（`#![no_std]` stripped `.so`，`-O3` + `panic=abort`）

| 协议库 | `Pure Table` (`--unroll none`) | `.text` / `.rodata` | `Auto-Unroll` (`--unroll auto`) | 状态说明 |
| :--- | ---: | ---: | ---: | :--- |
| **`s1` (`S1AP-PDU`, 1,058 types)** | **226.8 KiB** | `134.3 / 64.3 KiB` | **234.7 KiB** | `flat_ie` 未启用时 100% dead-strip；开 `--flatten-protocol-ie` 后 `.rodata` 再降 **-24.7%** |
| **`lte_uu` (8 逻辑信道, 3,672 types)** | **351.6 KiB** | `150.9 / 164.2 KiB` | **927.1 KiB** | `Pure Table` 已紧凑；`Auto` 体积精修归入 P2-1 |
| **`nr_uu` (8 逻辑信道, 3,344 types)** | **343.9 KiB** | `151.8 / 155.3 KiB` | **888.0 KiB** | `Pure Table` 已紧凑；`Auto` 体积精修归入 P2-1 |

---

## 2. 活跃性能优化路线（按真实业务速度 ROI 排序）

### P0-1：大稀疏 & 多扩展结构体零化/扫描风暴根治 + 0-bit `ENUMERATED { supported }` 特化
- **痛点（实测证据）**：
  1. **无效扩展零化与扫描风暴**：NR `BandNr` 含 14 根可选 + **145 个 R16/R17 扩展字段**，`PhyParametersCommon` 含 **102 个可选字段**，LTE `PhysicalConfigDedicated` 含 **96 个字段**。即使线上 `has_extensions == 0`（仅 1 bit），当前解码仍对 145 个字段逐个跨页写 `write_none_at`，编码仍跨多 KB 读取 145 次 `is_some()` 才确认无扩展；24 个 `BandNr` 连续落 Arena 直接刷爆 L1d/L2 缓存行。
  2. **~50% 枚举为 0-bit 存在即真**：统计显示 NR-RRC 全部 2,708 个枚举中 **1,375 个（50.8%）**、LTE-RRC 1,844 个枚举中 **913 个（49.5%）** 是单值 `ENUMERATED { supported }`（线上 0 载荷，值 100% 等价于 preamble bit），当前却逐个走函数调用 / 表项分发 / 分支判断。
  3. **表引擎 `preamble > 64` 慢路径**：[`vasn-codec-uper/src/table/sequence.rs`](../codec/vasn-codec-uper/src/table/sequence.rs) 在 `preamble_bits > 64` 时，编码逐字段调用 `writer.write_bit` 102–159 次后再二次扫描全字段，解码也逐 bit 判空，未做 64-bit word 批量写入与稀疏跳扫。
- **分层推进方案**：
  - **P0-1A（零 API 变更，立即可落地）**：
    1. **0-bit `ENUMERATED { supported }` 特化**：在表引擎（独立 fast kind / 微操作）与展开路径中直接将 `OPTIONAL` 单值枚举降格为 1-bit preamble 直写 `AsnOpt`（解码零载荷读取、编码零载荷分支）；
    2. **连续扩展区整块零化与判空**：当 `has_extensions == 0` 时对尾部连续扩展区做单次 `write_bytes(0)` 替代上百次散写；
    3. **表引擎大位图 & 混合稀疏位图快路径**：`preamble_bits > 64` 编码改为 64-bit word 打包 `write_bits`，解/编码均接入 `leading_zeros()` / 6-ISA `extract_set_indices` 跳扫，同时覆盖 `preamble <= 64` 混合必选+可选结构。
  - **P0-1B（结构性大收益，可配置 opt-in）**：
    - 复用已在 APER L3 验证的 **`Option<&'a FooExt<'a>>`** / 大稀疏可选子结构 `Option<&'a T>`（由编译选项/阈值控制，默认不破坏既有类型布局）：扩展全空时 **0 字节 Arena 分配、0 次散写、编码 1 条指针判空指令替代 145 次跨页读**，将 `BandNr` / `CellGroupConfig` 内存占用压缩 5×–10×。
- **预期收益**：`NR UE-NR-Capability` 提速 **1.8×–3.5×**，`NR CellGroupConfig` / `LTE Reconfig` 提速 **1.4×–2.5×**，`Pure Table` 与 `Auto-Unroll` 双受益。

### P0-2：UPER 高频列表向量化（`BatchBool` + 半定长 `BatchStruct` 快路径）
- **痛点**：
  1. `LTE UE-EUTRA-Capability` 含 `24×24`（现网最高 `32×32 = 1,024`）个 `BOOLEAN` 包装项，纯表高达 `23.5 µs`（`93.9 ns/B`）；
  2. `NR MeasReport`（`9.4 µs`）中的 68 个 `ResultsPerSSB-Index`（7 B，含 `OPTIONAL` 位图）未命中定长 `BatchStruct`，全程标量循环。
- **方案**：
  1. 新增 6-ISA **`BatchBool`** 算子（1-bit 批量展开/压缩至 `&[bool]`，**同时接入 UPER 表引擎与展开路径**），自动识别 `SEQUENCE OF BOOLEAN` 与单 `BOOLEAN` 包装 `SEQUENCE`；
  2. 新增 **“常见全满掩码快路径”半定长 `BatchStruct`**（例如 `ResultsPerSSB-Index` 检测到 `present=1, mask=0b111` 时以 31-bit 单窗口一次解出 4 字段，其余掩码回落标准路径）。
- **预期收益**：`LTE UE-EUTRA-Cap` 提速 **3×–6×**，`NR MeasReport` 提速 **2×–4×**，真正拉高真实业务的 `AVX2/NEON` 向量加速比。

### P1-1：S1AP 热点扁平消息展开（`--flatten-protocol-ie` + `--hot` 叠加）
- **痛点**：当前 `--flatten-protocol-ie` 仅走表引擎，虽然已比标准表模式快 `1.1×–2.1×`，但对比非扁平 `Full` 仍有 `1.7×–2.3×` 落差（`HandoverRequest` `5.8 µs` vs `2.6 µs`、`InitialContextSetupReq` `3.5 µs` vs `1.45 µs`）。
- **方案**：支持 `--hot` 与 `--flatten-protocol-ie` 叠加，对热点扁平消息（`InitialUEMessage` / `InitialContextSetupReq` / `HandoverRequest` 等）生成专用展开代码，并把 `--flatten-protocol-ie` 纳入 `benches/evolve.py` 标准基准矩阵。
- **预期收益**：S1AP 核心业务兼具零协议壳体与零表解释开销，吞吐突破 **`4–6+ Gbps`**。

### P1-2：补齐 6-ISA 底层 SIMD 算子短板
- **痛点（已核对源码）**：
  1. [`vasn-simd/src/ops/preamble.rs`](../codec/vasn-simd/src/ops/preamble.rs) 的 `extract_set_indices` 仍透传标量 `swar`（64 B 耗时 `325 ns`）；
  2. [`vasn-simd/src/ops/bit_copy.rs`](../codec/vasn-simd/src/ops/bit_copy.rs) 非 32/64 B 整倍尾部全回落标量（64 B 非对齐拷贝 AVX2 仅比 SWAR 快 `1.14×`）；
  3. [`vasn-codec-uper/src/primitives.rs`](../codec/vasn-codec-uper/src/primitives.rs) 中 `batch_int` / `BatchStruct` 非对齐场景存在栈清零与二次拷贝胶水（占 35%–58% 耗时）。
- **方案**：为 `preamble::extract_set_indices` 补全 6-ISA 实现（AVX2/NEON LUT + `vpshufb`/`vtbl`、AVX-512 `vpcompressw`、SVE `compact`）；为 `bit_copy` 增加 overlapping vector tail；为 `BitReader`/`BitWriter` 增加受控直通窗口消除二次拷贝。
- **预期收益**：`preamble` **4×–8×**，`bit_copy` **2.5×–3.5×**，`batch_int`/`BatchStruct` 端到端 **+30%–50%**。

### P2：非关键优化（BIN 体积精修 & 极端微基准，按需实施）
- **P2-1：`unroll = auto` 冷展开门控收紧（仅 BIN 体积 / 编译速度优化）**：当前 `Pure Table` 已压缩至 `227–352 KiB` 且 `Auto` 全面提速无倒挂；后续若需把 `lte_uu_auto` / `nr_uu_auto`（`~900 KiB`）进一步压向 `~450–550 KiB`，可单独收紧冷结构体自动展开阈值。
- **P2-2：UPER 6 B 短包 `UL-CCCH` 解码 `CHOICE` 冷臂外提**：对称补齐编码侧已有的冷臂外提，消除 `26 ns` vs `4.4 ns` 落差（仅面向极致 RACH 亚 15 ns 场景）。

---

## 3. 已落地重大性能里程碑归档（`v0.3.0` → `v0.5.0-dev`）

- **Phase 5 Tracks A–D (`v0.1.0–v0.3.0`)**：`encode_open_type_dyn` 去闭包膨胀（`.text` -78%）、UPER `BitWriter` 零栈帧 SROA（`UL-CCCH` 编码达 `10.8 Gbps`）、6-ISA `k=10/12` 向量化与非对齐 pre-shift/post-splice、消除双次 IOC 查找与 O(1) `load_refill_word`（详见 [`docs/perf-ledger.md`](perf-ledger.md) Entries #0–#5）。
- **True Pure Table Engine & Fast Table VM (`Stage 1 → 3B`)**：统一表引擎支持扩展组 `[[ ... ]]`、`CHOICE`、`KeyedOpenType`、`FastExtEnum`、零 `Drop` `AsnOpt<T>`、裁剪 IR、零重定位自定义分派、内联微操作、`BitWindowRun`、`SeqOfTableStruct`、`BatchConstrainedInt`。最小 `.so` 降幅 **-84.4% ~ -87.2%（6.4×–7.8×）**（`s1`: `1,452 → 227 KiB`，`lte_uu`: `2,690 → 352 KiB`，`nr_uu`: `2,718 → 344 KiB`）。
- **3GPP ProtocolIE 扁平化 (`v0.4.0`)**：`--flatten-protocol-ie` 全自动覆盖 L1/L2/L3/顶层信封，S1AP/X2AP/NGAP 残余 `ProtocolExtensionField*` 与 `APER_IOC_TABLES` 全部归零，S1AP 实测提速 **1.11×–2.11×**，`.rodata` 再降 **24.7%**。
- **P0-0 全链路零拷贝原地解码 + 单一零拷贝 API + CGU 去重 (`6c7f667`)**：全链路改写为 `__decode_into(dst: *mut Self)` 并统一公开入口为 `decode_pdu -> Result<&'a mut Self, CodecError>`；1,779 个解码函数中 `栈帧 ≥ 512 B` 归零（最大 `81,920 B → 440 B`）；根治全部展开倒挂（`NR CellGroupConfig` **3.71×**、`LTE Reconfig` **2.00×**、`NR UE-Cap` **1.58×**）；`lte_uu_auto` / `nr_uu_auto` 体积再降 **-11.3% / -12.3%**；消除 `fields_fast` 跨 CGU 3×–4× 复制（`23.2 KB → 7.1 KB`）及 `flat_ie` 未启用时 100% dead-strip（`-79 KB`）。
