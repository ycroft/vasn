# `vasn` 面向真实 4G/5G 业务的性能优化路线 (`docs/perf-roadmap.md`)

> **基线版本**：`main`（P0-0 全链路零拷贝 `__decode_into` + 单一 `decode_pdu -> Result<&'a mut Self>` + 表引擎 CGU 去重 & `flat_ie` dead-strip），默认 `-O3`、`AVX2+BMI2`（`Intel Xeon @ 2.00GHz`）。
> **语料范围**：17 条经 Wireshark `tshark 4.2.2` 零错误认证 + `vasn-tracer-cli roundtrip` 比特级一致校验的真实 3GPP 码流（`6 B ~ 1,323 B`，定义见 `benches/corpus/corpus_3gpp.json`）。
> **模式命名**：全仓统一采用正交参数 `--unroll=none|auto|all` + `--hot`（**Pure Table** / **Auto-Unroll** / **Hot-Guided** / **Full-Unroll**）；`v0.3.0` → Stage 3B 历史演进归档于 [`docs/tier0-refactor-results.md`](tier0-refactor-results.md)。

---

## 1. 当前性能与体积全景

### 1.1 最小业务库 BIN 体积（默认 `-O3`）

> `#![no_std]` 最小 `cdylib`（`panic=abort` + `--gc-sections` + `strip`，仅导出顶层 PDU 零拷贝编解码入口，0 字节 `std` 污染）。

| 协议库 | `Pure Table` (`--unroll none`) | `.text` / `.rodata` | `Auto-Unroll` (`--unroll auto`) | 当前状态诊断 |
| :--- | ---: | ---: | ---: | :--- |
| **`s1` (`S1AP-PDU`, 1,058 types)** | **226.8 KiB** | `134.3 / 64.3 KiB` | **234.7 KiB** | `flat_ie` 主引擎未启用时 100% dead-strip；开 `--flatten-protocol-ie` 后 `.rodata` 再降 **-24.7%** |
| **`lte_uu` (8 逻辑信道, 3,672 types)** | **351.6 KiB** | `150.9 / 164.2 KiB` | **927.1 KiB** | 较 `v0.4.0` 降 **-121 KB (-11.3%)**；`Auto-Unroll` 仍为 `Pure Table` 的 **2.64×**（见 P0-A） |
| **`nr_uu` (8 逻辑信道, 3,344 types)** | **343.9 KiB** | `151.8 / 155.3 KiB` | **888.0 KiB** | 较 `v0.4.0` 降 **-127 KB (-12.3%)**；`Auto-Unroll` 仍为 `Pure Table` 的 **2.58×**（见 P0-A） |

### 1.2 真实 4G/5G 业务编解码时延快照（AVX2 中位数 `ns`，零拷贝 `decode_pdu -> &mut Self`）

> 全 17 条真实 3GPP 码流已 **100% 满足严格单调性 `Pure Table ≥ Auto-Unroll ≥ Hot-Guided`**，`bench_avx2` 全部 1,779 个解码函数中 **0 个函数栈帧 ≥ 512 B**（最大栈帧 `440 B`，原 `81,920 B`）。

| 协议与消息 | 长度 | `Pure Table` Dec / Enc | `Auto-Unroll` Dec / Enc | `Hot-Guided` Dec / Enc | 关键观察 / 当前瓶颈 |
| :--- | ---: | ---: | ---: | ---: | :--- |
| **S1AP `S1SetupRequest` (标准 / Flat)** | 35 B | `738 / 537` · **490 / 390** | `717 / 507` · **483 / 374** | `226 / 91` | Flat 较非扁平提速 **1.55× / 1.31×**；`S1apPdu` 仅 `40 B` |
| **S1AP `InitialUEMessage` (标准 / Flat)** | 117 B | `1,185 / 904` · **726 / 652** | `1,188 / 903` · **737 / 670** | `600 / 431` | Flat 提速 **1.96× / 2.11×**（顺序游标 + 零壳体分配） |
| **S1AP `InitialContextSetupReq` (标准 / Flat)** | 546 B | `4,142 / 3,469` · **3,491 / 3,046** | `3,924 / 3,291` · **3,296 / 2,845** | `2,406 / 1,934` | 6 E-RAB 列表直出 `&[ERabToBeSetupItemCtxtSuReq]` |
| **S1AP `HandoverRequest` (标准 / Flat)** | 1,148 B | `6,836 / 5,606` · **5,830 / 4,876** | `6,411 / 5,203` · **5,508 / 4,469** | `4,282 / 3,248` | 8 E-RAB + 透明容器，吞吐达 `2.14 / 2.83 Gbps` |
| **LTE `SIB1`** | 31 B | `1,500 / 1,142` | `1,473 / 1,068` | `737 / 574` | `Hot-Guided` 提速 **2.0×** |
| **LTE `MeasReport` (8 邻区+CGI)** | 77 B | `3,273 / 2,560` | `3,190 / 2,512` | `1,900 / 1,442` | `Pure Table` 较 `v0.4.0` 提速 **12%** |
| **LTE `UE-EUTRA-Cap` (32 频段)** | 250 B | **`23,476 / 21,939`** | `6,966 / 6,004` | `5,615 / 4,311` | **P0-B 瓶颈**：含 `32×32 = 1,024` 个 `BOOLEAN`，缺 `BatchBool` |
| **LTE `RRCConnReconfig` (8 DRB)** | 452 B | `11,938 / 9,615` | **`6,521 / 5,117`** | **`6,083 / 4,953`** | P0-0 使 `Hot-Guided` 提速 **2.00× (-50.0%)** |
| **NR `SIB1`** | 75 B | `2,588 / 2,014` | **`2,041 / 1,550`** | **`1,945 / 1,465`** | P0-0 消除 `Auto-Unroll` 倒挂，提速 **-32.0%** |
| **NR `MeasReport` (8 邻区×8 SSB)** | 321 B | **`9,359 / 7,412`** | **`9,363 / 7,423`** | `7,629 / 4,642` | **P0-B 瓶颈**：68 个 `ResultsPerSSB-Index` 含 `OPTIONAL` 位图未命中 `BatchStruct` |
| **NR `CellGroupConfig` (10 Bearer+4 SCell)** | 611 B | `18,978 / 14,561` | **`12,429 / 9,005`** | **`11,693 / 8,617`** | P0-0 彻底根治倒挂：`Auto` **2.64× (-62.1%)**、`Hot-Guided` **3.71× (-73.0%)** |
| **NR `RRCReconfiguration`** | 908 B | `7,544 / 5,706` | **`6,117 / 4,533`** | **`5,751 / 4,442`** | `Hot-Guided` 达 `1.26 / 1.64 Gbps` |
| **NR `UE-NR-Capability` (24 Band+64 CA)** | 1,323 B | `48,788 / 36,274` | **`40,092 / 30,791`** | **`23,343 / 17,919`** | P0-0 使 `Auto` 提速 **-22.0%**、`Hot-Guided` **1.58× (-36.9%)** |
| **NR / LTE `UL-CCCH`** | 6 B | `130 / 90` · `198 / 118` | `107 / 68` · `119 / 76` | `26.3 / 4.4` · `34.6 / 5.0` *(Full)* | 编码达 `~10 Gbps`，短包解码冷臂外提留作 P2 |

---

## 2. 已落地成果归档（`v0.3.0` → `v0.5.0-dev`）

- **True Pure Table Engine & Fast Table VM（Stage 1 → 3A → 3B）**：统一表引擎支持 `ext_count > 0`（含 `[[ ... ]]` 扩展组）、`CHOICE`、`KeyedOpenType`、`FastExtEnum`、零 `Drop` `AsnOpt<T>`、裁剪 IR、零重定位自定义分派、内联微操作、`BitWindowRun`、`SeqOfTableStruct`、`BatchConstrainedInt`。最小 `.so` 降幅 **-84.4% ~ -87.2%**（6.4×–7.8×）。
- **APER `KeyedOpenType` 热路径精修 + 模块化 + 命名统一**：消除 `dyn FnMut` 虚调用与非 padded 子 `BitReader` 回退；7 个巨型文件拆分为 46 个子模块；全仓统一 `--unroll=none|auto|all` + `--hot`。
- **公共 API 白名单（`--api-roots-only` / `--api`）**：仅对指定根类型生成公共编解码入口，减少生成代码与编译耗时。
- **3GPP ProtocolIE 结构扁平化（`--flatten-protocol-ie`）**：全自动覆盖 L1-List / L1-ChoiceExt / L2 容器 / L3 跨版本稳定 `Option<&'a FooExt<'a>>` / 顶层 PDU 信封；S1AP/X2AP/NGAP 残余 `ProtocolExtensionField*` 与 `APER_IOC_TABLES` 全部归零，S1AP 实测提速 **1.11×–2.11×** 且 `.rodata` 降 **24.7%**。
- **P0-0 全链路零拷贝原地解码（`__decode_into` + 单一 `decode_pdu -> Result<&'a mut Self>` + 运行时 CGU 去重）**：
  - 统一 `Table` / `Unrolled` 布局为 `#[repr(C)]` + `AsnOpt<T>`（新增 `write_none_at` / `some_payload_ptr` / `mark_some_at`）与 `#[repr(C, u16)]` `CHOICE` / `OpenTypeEnum`；
  - UPER & APER 全链路改为指针原地构造 `__decode_into(reader, arena, dst: *mut Self)`（覆盖 `SEQUENCE`、`SparsePreamble`、冷扩展、`CHOICE`、`KeyedOpenType`、`StaticCapVec`、`__vasn_decode_slice_into`），并收口为唯一零拷贝入口 `pub fn decode_pdu(bytes, arena) -> Result<&'a mut Self, CodecError>` + `encode_pdu`（彻底删除按值 `decode` / `decode_with_key`）；
  - `bench_avx2` 全部 1,779 个解码函数中 `栈帧 ≥ 512 B` 归零（最大栈帧 `81,920 B → 440 B`），彻底根治全部展开倒挂（`NR CellGroupConfig` **3.71×**、`LTE Reconfig` **2.00×**、`NR UE-Cap` **1.58×**），同时 `lte_uu_auto` / `nr_uu_auto` `.so` 反向缩小 **-11.3% / -12.3%（-121 / -127 KB）**；
  - 同步消除 `table/fields_fast` 跨 CGU 3×–4× 复制（`23.2 KB → 7.1 KB`）并为 APER `flat_ie` 增加可选 [`FlatIeOps`](file:///home/antigravity/ycroft/vasn/codec/vasn-codec-aper/src/table/schema.rs) 分发表，未启用 `--flatten-protocol-ie` 时主引擎 100% dead-strip（收回 `-79 KB`）。

---

## 3. 下一阶段活跃优化路线（`v0.5.0` 候选，按 ROI 排序）

### P0-A：收紧 `unroll = auto`（默认档）冷膨胀门控 + 表引擎稀疏跳过
- **问题**：尽管 P0-0 已将 `nr_uu_auto` / `lte_uu_auto` 从 `~1.04 MB` 压到 `~900 KB`，默认 `--unroll auto` 仍为 `Pure Table`（`~350 KB`）的 **2.6×**，主因是仍自动展开了大量巨型冷结构体（`PhysicalConfigDedicated`、`PucchConfig`、`PuschConfig` 等）。
- **方案**：基于 P0-0 后的真实速度与体积数据，将 `SimdAnalysisPass` 自动展开门控收敛至高 ROI 紧凑算子，并在表引擎内补齐零 BIN 稀疏位图快路径，使 `Auto-Unroll` 兼具接近 `Pure Table` 的体积与接近 `Hot-Guided` 的吞吐。

### P0-B：UPER 高频列表向量化（`BatchBool` + 半定长 `BatchStruct` 快路径）
- **问题**：
  1. `LTE UE-EUTRA-Capability`（250 B）含 `32×32 = 1,024` 个 `BOOLEAN` 包装项，当前逐 bit 标量读写（Pure Table `23.5 µs`）；
  2. `NR MeasReport`（321 B，`9.4 µs`）中的 `ResultsPerSSB-Index`（仅 7 B，68 个波束）因内含 `OPTIONAL` 位图未命中严格定长 `BatchStruct`，全程标量循环。
- **方案**：
  1. 新增 **`BatchBool`** 算子（1-bit 批量展开/压缩至 `&[bool]`，**同时接入 UPER 表引擎与展开路径**），自动识别 `SEQUENCE OF BOOLEAN` 与单 `BOOLEAN` 包装 `SEQUENCE`；
  2. 探索 **“常见全满掩码快路径”半定长 `BatchStruct`**（例如 `ResultsPerSSB-Index` 检测到 `present=1, mask=0b111` 时以 31-bit 单窗口一次解出 4 字段，其余掩码回落标准路径）。
- **预期收益**：`LTE UE-EUTRA-Cap` 提速 **3×–6×**，`NR MeasReport` 提速 **2×–4×**，Pure Table 与 Auto-Unroll 双受益。

### P1-C：补全 6-ISA 底层 SIMD 算子短板
- **问题（已核对当前源码）**：
  1. `codec/vasn-simd/src/ops/preamble.rs` 的 `extract_set_indices` 仍直接透传标量 `swar::extract_set_indices`（64 B 耗时 `325 ns`，但 NR `BandNR` 159 字段、`PhyParametersCommon` 102 字段已触发）；
  2. `codec/vasn-simd/src/ops/bit_copy.rs` 在非 32/64 B 整倍尾部全部回落标量 `shift_copy_bytes_swar`（64 B 非对齐拷贝 AVX2 仅比 SWAR 快 `1.17×`）；
  3. `codec/vasn-codec-uper/src/primitives.rs` 中 `decode/encode_batch_constrained_u16` 与 `encode_batch_fixed_struct` 在非对齐场景先清零栈缓冲再二次拷贝，胶水开销占 35%–58%。
- **方案**：
  1. 为 `preamble::extract_set_indices` 实现 6-ISA 向量化（AVX2/NEON 256-entry LUT + `vpshufb`/`vtbl`、AVX-512 `vpcompressw`、SVE `compact`）；
  2. 为 `bit_copy` 增加 overlapping vector tail 消除标量尾部；
  3. 为 `BitReader`/`BitWriter` 增加受控直通窗口，消除 `batch_int` / `BatchStruct` 栈清零与二次拷贝。
- **预期收益**：`preamble` 提速 **4×–8×**，`bit_copy` 提速 **2.5×–3.5×**，`batch_int` / `BatchStruct` 端到端提速 **30%–50%**。

### P1 / 备选-D（暂挂起）：UPER 大稀疏 `OPTIONAL` 结构体 `Option<&'a T>` 自动间接化
- **背景**：NR `CellGroupConfig`（`34.8 KB`，611 B 码流消耗 ~170 KB Arena）、`SCellConfig`、`ServingCellConfig` 等大稀疏结构在现网 90%+ 字段缺省。
- **现状**：APER 扁平化已验证 `FieldOptionalKind::OPT_ARENA_REF`（8 B `Option<&'a T>` + 缺省零分配）在表引擎完全跑通。因涉及 UPER 生成结构体字段类型（`AsnOpt<T>` → `Option<&'a T>`），按 owner 决策当前挂起，后续做 RRC 内存占用/超大消息专项优化时重启（建议做成可配置阈值/opt-in 策略）。

### P2-E：精细化收尾项（低优先级）
- **UPER 短包 `UL-CCCH`（6 B）解码 `CHOICE` 冷臂外提**：对称补齐编码侧已有的冷臂外提，消除 `26 ns` vs `4.4 ns` 的编解码落差（仅面向极致 RACH 亚 15 ns 场景）。
- **S1AP 热点扁平消息按需展开**：允许 `--hot` 与 `--flatten-protocol-ie` 叠加时对极少数热点扁平消息（如 `InitialUEMessage`）生成专用展开路径，并将 `--flatten-protocol-ie` 纳入 `benches/evolve.py` 标准基准矩阵。
