# `vasn` 面向真实 4G/5G 业务的性能优化路线 (`docs/perf-roadmap.md`)

> **基线版本**：`v0.4.0`（`fd8eec0`），默认 `-O3`、`AVX2+BMI2`（`Intel Xeon @ 2.00GHz`）。
> **语料范围**：17 条经 Wireshark `tshark 4.2.2` 零错误认证 + `vasn-tracer-cli roundtrip` 比特级一致校验的真实 3GPP 码流（`6 B ~ 1,323 B`，定义见 `benches/corpus/corpus_3gpp.json`）。
> **模式命名**：全仓统一采用正交参数 `--unroll=none|auto|all` + `--hot`（**Pure Table** / **Auto-Unroll** / **Hot-Guided** / **Full-Unroll**）；`v0.3.0` → Stage 3B 历史演进与详细对照归档于 [`docs/tier0-refactor-results.md`](tier0-refactor-results.md)。

---

## 1. `v0.4.0` 当前性能与体积全景

### 1.1 最小业务库 BIN 体积（默认 `-O3`）

> `#![no_std]` 最小 `cdylib`（`panic=abort` + `--gc-sections` + `strip`，仅导出顶层 PDU 编解码入口，0 字节 `std` 污染；S1AP Flat 对比见下方独立注记）。

| 协议库 | `Pure Table` (`--unroll none`) | `.text` / `.rodata` | `Auto-Unroll` (`--unroll auto`) | 当前状态诊断 |
| :--- | ---: | ---: | ---: | :--- |
| **`s1` (`S1AP-PDU`, 1,058 types)** | **197.4 KB** | `111.8 / 61.2 KB` | 207.5 KB | 极紧凑；开 `--flatten-protocol-ie` 后 `.rodata` 再降 **-24.7%**（`87.9 → 66.2 KB`，`cdylib` 总降 `-21.7 KB`），`rustc -O3` 编译提速 **-40.6%** |
| **`x2` (`X2AP-PDU`, 1,635 types)** | **269.4 KB** | `140.5 / 94.0 KB` | 285.3 KB | 极紧凑；开 `--flatten-protocol-ie` 消除全部 233 个空扩展壳与全部 `APER_IOC_TABLES` |
| **`lte_uu` (8 逻辑信道, 3,672 types)** | **354.4 KB** | `153.4 / 165.0 KB` | **1,045.4 KB** | **⚠️ `Auto-Unroll` 膨胀 2.95×**（大量大稀疏结构被自动展开） |
| **`nr_uu` (8 逻辑信道, 3,344 types)** | **346.2 KB** | `153.7 / 156.2 KB` | **1,012.0 KB** | **⚠️ `Auto-Unroll` 膨胀 2.92×**（且导致 `CellGroupConfig` 解码倒挂） |

### 1.2 真实 4G/5G 业务编解码时延快照（AVX2 中位数 `ns`）

| 协议与消息 | 长度 | `Pure Table` Dec / Enc | `Auto-Unroll` Dec / Enc | 关键观察 / 当前瓶颈 |
| :--- | ---: | ---: | ---: | :--- |
| **S1AP `S1SetupRequest` (Flat)** | 35 B | **490 / 390** | **483 / 374** | 较默认非扁平提速 **1.55× / 1.31×**；`S1apPdu` 栈体积 `48 → 40 B` |
| **S1AP `InitialUEMessage` (Flat)** | 117 B | **726 / 652** | **737 / 670** | 较默认非扁平提速 **1.96× / 2.11×**（顺序游标快路径 + 零壳体分配） |
| **S1AP `InitialContextSetupReq` (Flat)** | 546 B | **3,491 / 3,046** | **3,296 / 2,845** | 6 E-RAB 列表直出 `&[ERabToBeSetupItemCtxtSuReq]`，提速 **1.23× / 1.11×** |
| **S1AP `HandoverRequest` (Flat)** | 1,148 B | **5,830 / 4,876** | **5,508 / 4,469** | 8 E-RAB + 透明容器，提速 **1.23× / 1.14×** |
| **LTE `SIB1`** | 31 B | `1,570 / 1,197` | `1,475 / 1,128` | `Auto-Unroll` 略快 6% |
| **LTE `MeasReport` (8 邻区+CGI)** | 77 B | `3,716 / 2,968` | `3,295 / 2,609` | 吞吐仅 `~0.19 Gbps` |
| **LTE `UE-EUTRA-Cap` (32 频段)** | 250 B | **`25,006 / 24,887`** | `7,506 / 5,728` | 含 `32×32 = 1,024` 个 `BOOLEAN`，表引擎与展开均缺 `BatchBool` |
| **LTE `RRCConnReconfig` (8 DRB)** | 452 B | `13,068 / 10,277` | `9,437 / 5,331` | `BatchStruct` + `FixedBitWindow` 有效（dec -28% / enc -48%） |
| **NR `SIB1`** | 75 B | `2,938 / 2,159` | `3,000 / 1,634` | `Auto-Unroll` 编码 -24%，解码持平（+2%） |
| **NR `MeasReport` (8 邻区×8 SSB)** | 321 B | **`9,625 / 8,067`** | **`9,617 / 8,075`** | **P0 瓶颈**：`Auto-Unroll` **1.00× 零加速**；68 个 `ResultsPerSSB-Index` 含 `OPTIONAL` 位图未命中 `BatchStruct` |
| **NR `CellGroupConfig` (10 Bearer+4 SCell)** | 611 B | **`21,071 / 15,118`** | **`32,776 / 9,301`** | **P0 倒挂**：`Auto-Unroll` 解码退化 **+55.5%**（`Hot-Guided` 更退化至 `43.4 µs`）；结构体 `26.8 KB`（275× Arena 放大） |
| **NR `RRCReconfiguration`** | 908 B | `7,708 / 6,163` | **`6,587 / 4,818`** | `Auto-Unroll` dec -14.5% / enc -21.8%（达 `1.10 / 1.51 Gbps`） |
| **NR `UE-NR-Capability` (24 Band+64 CA)** | 1,323 B | **`46,976 / 37,444`** | **`51,381 / 31,270`** | **P0/P1 瓶颈**：`Auto-Unroll` 解码亦退化 **+9.4%**；宽 preamble（`BandNR` 159 字段）+ 嵌套稀疏结构 |
| **NR / LTE `UL-CCCH`** | 6 B | `125 / 96` · `197 / 129` | `105 / 68` · `138 / 79` | `Full-Unroll` 下编码 `3.9 / 4.2 ns`，解码 `23.9 / 25.8 ns`（冷臂未外提） |

---

## 2. 已落地成果归档（`v0.3.0` → `v0.4.0`）

- **True Pure Table Engine & Fast Table VM（Stage 1 → 3A → 3B）**：统一表引擎支持 `ext_count > 0`（含 `[[ ... ]]` 扩展组）、`CHOICE`、`KeyedOpenType`、`FastExtEnum`、零 `Drop` `AsnOpt<T>`、裁剪 IR、零重定位自定义分派、内联微操作、`BitWindowRun`、`SeqOfTableStruct`、`BatchConstrainedInt`。最小 `.so` 降幅 **-84.4% ~ -87.2%**（6.4×–7.8×），NR-RRC Pure Table 全面反超原 `v0.3.0` `Hot-Guided`。
- **APER `KeyedOpenType` 热路径精修 + 模块化 + 命名统一**：消除 `dyn FnMut` 虚调用与非 padded 子 `BitReader` 回退；7 个巨型文件拆分为 46 个子模块；全仓统一 `--unroll=none|auto|all` + `--hot`。
- **公共 API 白名单（`--api-roots-only` / `--api`）**：仅对指定根类型生成 `pub fn decode_pdu` / `encode_pdu`，减少生成代码与编译耗时。
- **3GPP ProtocolIE 结构扁平化（`--flatten-protocol-ie`）**：全自动覆盖 L1-List / L1-ChoiceExt / L2 容器 / L3 跨版本稳定 `Option<&'a FooExt<'a>>` / 顶层 PDU 信封；S1AP/X2AP/NGAP 残余 `ProtocolExtensionField*` 与 `APER_IOC_TABLES` 全部归零，S1AP 实测提速 **1.11×–2.11×** 且 `.rodata` 降 **24.7%**。

---

## 3. 下一阶段活跃优化路线（`v0.5.0` 候选，按 ROI 排序）

### P0-0（首要根治）：展开路径全链路零拷贝原地构造（`__decode_into` + 统一 `AsnOpt<T>`）
- **问题（`objdump` 全量扫描证实）**：当前展开解码采用按值返回 `fn decode() -> Result<Self>`，`bench_avx2` 中多达 **331 个**展开函数存在 `>=512 B` 栈帧或 `memcpy`（**228 个调 `memcpy`、69 个触发 4 KB 栈探测**），例如 `CellGroupConfig::decode` 栈帧 **81.9 KB** + 7 次 `memcpy`、`ServingCellConfig::__decode_into` **77.8 KB** + 3 次 `memcpy`（缺省 `None` 的 7.7 KB `Option<UplinkConfig>` 也全量搬运）、`DlDcchMessageTypeC1::decode` **53.2 KB** + 17 次 `memcpy`、`__vasn_decode_slice::<SCellConfig>` **53.2 KB**。这直接导致 `Auto-Unroll`（+55.5%）与 `Hot-Guided`（+105.8%）在 `CellGroupConfig` 上反比 `Pure Table` 更慢。
- **方案**：
  1. `Unrolled` 结构体与 `Pure Table` 统一采用 `#[repr(C)]` + `AsnOpt<T>`（新增 `write_none_at` / `some_payload_ptr` / `mark_some_at`，缺省仅写 1 字节 `0u8`、同时统一不同 `--unroll` 档位 API），`CHOICE` 统一 `#[repr(C, u16)]`；
  2. 全链路改为指针原地写 `__decode_into(reader, arena, dst: *mut Self)`，贯穿 `SEQUENCE`（含 `SparsePreamble` 与冷扩展）、`CHOICE`、`SEQUENCE OF`（`__vasn_decode_slice_into`）及 `Table ↔ Unrolled` 边界；
  3. 顶层保留 `decode_pdu` 兼容，新增 `decode_pdu_into` / `decode_pdu_in_arena` 消除最外层大 PDU 返回值拷贝。
- **预期收益**：展开路径大栈帧（80 KB → ~128 B）、栈探测与 `memcpy` 全面清零，恢复 `Unrolled` / `Hot-Guided` 相对 `Pure Table` 的真实性能优势。

### P0-A（在 P0-0 实测后跟进）：收紧 `unroll = auto`（默认档）冷膨胀门控 + 表引擎稀疏跳过
- **问题**：默认 `--unroll auto` 自动展开大量巨型冷结构体（`PhysicalConfigDedicated` 51.5 KB、`PucchConfig` 35 KB、`PuschConfig` 31.5 KB），导致 `nr_uu_auto` / `lte_uu_auto` 从 `~350 KB` 膨胀至 `~1.0 MB`（3×）。
- **方案**：在 P0-0 消除拷贝干扰后，基于真实速度与体积数据将 `SimdAnalysisPass` 门控收敛至高 ROI 紧凑算子，并在表引擎内补齐零 BIN 稀疏位图快路径。

### P0-B：UPER 高频列表向量化（`BatchBool` + 半定长 `BatchStruct` 快路径）
- **问题**：
  1. `LTE UE-EUTRA-Capability`（250 B）含 `32×32 = 1,024` 个 `BOOLEAN` 包装项，当前逐 bit 标量读写（Pure Table `25.2 µs`）；
  2. `NR MeasReport`（321 B，`10.1 µs`）中的 `ResultsPerSSB-Index`（仅 7 B，68 个波束）因内含 `OPTIONAL` 位图未命中严格定长 `BatchStruct`，全程标量循环。
- **方案**：
  1. 新增 **`BatchBool`** 算子（1-bit 批量展开/压缩至 `&[bool]`，**同时接入 UPER 表引擎与展开路径**），自动识别 `SEQUENCE OF BOOLEAN` 与单 `BOOLEAN` 包装 `SEQUENCE`；
  2. 探索 **“常见全满掩码快路径”半定长 `BatchStruct`**（例如 `ResultsPerSSB-Index` 检测到 `present=1, mask=0b111` 时以 31-bit 单窗口一次解出 4 字段，其余掩码回落标准路径）。
- **预期收益**：`LTE UE-EUTRA-Cap` 提速 **3×–6×**，`NR MeasReport` 提速 **2×–4×**，Pure Table 与 Auto-Unroll 双受益。

### P1-C：补全 6-ISA 底层 SIMD 算子短板
- **问题（已核对当前源码）**：
  1. `codec/vasn-simd/src/ops/preamble.rs` 的 `extract_set_indices` 仍直接透传标量 `swar::extract_set_indices`（64 B 耗时 `337 ns`，但 NR `BandNR` 159 字段、`PhyParametersCommon` 102 字段已触发）；
  2. `codec/vasn-simd/src/ops/bit_copy.rs` 在非 32/64 B 整倍尾部全部回落标量 `shift_copy_bytes_swar`（64 B 非对齐拷贝 AVX2 仅比 SWAR 快 `1.17×`）；
  3. `codec/vasn-codec-uper/src/primitives.rs` 中 `decode/encode_batch_constrained_u16` 与 `encode_batch_fixed_struct` 在非对齐场景先清零栈缓冲再二次拷贝，胶水开销占 35%–58%。
- **方案**：
  1. 为 `preamble::extract_set_indices` 实现 6-ISA 向量化（AVX2/NEON 256-entry LUT + `vpshufb`/`vtbl`、AVX-512 `vpcompressw`、SVE `compact`）；
  2. 为 `bit_copy` 增加 overlapping vector tail 消除标量尾部；
  3. 为 `BitReader`/`BitWriter` 增加受控直通窗口，消除 `batch_int` / `BatchStruct` 栈清零与二次拷贝。
- **预期收益**：`preamble` 提速 **4×–8×**，`bit_copy` 提速 **2.5×–3.5×**，`batch_int` / `BatchStruct` 端到端提速 **30%–50%**。

### P1 / 备选-D（暂挂起）：UPER 大稀疏 `OPTIONAL` 结构体 `Option<&'a T>` 自动间接化
- **背景**：NR `CellGroupConfig`（`26.8 KB`，611 B 码流消耗 `168 KB` Arena，275× 放大）、`SCellConfig`（`25.1 KB`）、`ServingCellConfig`（`20.7 KB`）等大稀疏结构在现网 90%+ 字段缺省。
- **现状**：APER 扁平化已验证 `FieldOptionalKind::OPT_ARENA_REF`（8 B `Option<&'a T>` + 缺省零分配）在表引擎完全跑通。因涉及 UPER 生成结构体字段类型（`AsnOpt<T>` → `Option<&'a T>`），按 owner 决策当前挂起，后续做 RRC 内存占用/超大消息专项优化时重启（建议做成可配置阈值/opt-in 策略）。

### P2-E：精细化收尾项（低优先级）
- **Unrolled `MaybeUninit<Self>` 原地写回**：缓解大结构体在显式 `--hot` / `Full-Unroll` 路径下的栈帧膨胀与栈探测。
- **UPER 短包 `UL-CCCH`（6 B）解码 `CHOICE` 冷臂外提**：对称补齐编码侧已有的冷臂外提，消除 `24 ns` vs `5 ns` 的编解码落差（仅面向极致 RACH 亚 15 ns 场景）。
- **S1AP 热点扁平消息按需展开**：允许 `--hot` 与 `--flatten-protocol-ie` 叠加时对极少数热点扁平消息（如 `InitialUEMessage`）生成专用展开路径，并将 `--flatten-protocol-ie` 纳入 `benches/evolve.py` 标准基准矩阵。
