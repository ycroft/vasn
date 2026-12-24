# `vasn` 自顶向下性能分析方法论 (`docs/perf-analysis-methodology.md`)

> 配合 [`benches/EVOLVE_PROTOCOL.md`](../benches/EVOLVE_PROTOCOL.md) 与 `vasn-perf-evolve` Skill 使用。
> 目标：在不依赖猜测、不依赖手工 `--hot` 配置的前提下，从混合现网码流基线出发，高效定位 APER 与 UPER 的高收益**结构性性能瓶颈**。

---

## 核心原则

1. **只以开箱即用档位为基准**：主基线与优化目标固定为 **`Pure Table`（`--unroll none`）** 与 **`Auto-Unroll`（`--unroll auto`）**，不把手工配置 `hot = ...` 的 profile 纳入性能基线或门禁。
2. **只测编解码库本身**：基准定时环内严禁混入 `.clone()`、重复构建外层结构体、跨场景预测器残留或未展开的间接查表；每次新增测量前先确认被测耗时归属编解码库。
3. **先聚焦纯性能（时延与吞吐）**：不以内存放大倍率为前期排序指标；只有当实测数据显示内存分配/写零/缓存缺失直接拖慢执行时间时，才针对该热路径处理。
4. **先实证、后归因**：绝不根据宏观平均数（如单包大小或平均 Arena 字节）直接臆测缓存缺失或分支问题；所有瓶颈判断必须由 `callgrind`、`cachegrind --cache-sim=yes --branch-sim=yes`、`objdump` / `aarch64-linux-gnu-objdump` 与 `llvm-mca` 实测确认。
5. **严格单调不劣化验收门禁（Mandatory）**：**每一次优化都不得比前一次已验收版本更差**（同时覆盖解码与编码、APER 与 UPER、`Auto` 与 `Table`）。除常规 35 项快照比对外，每次迭代 `KEEP` 前必须通过 `python3 benches/evolve.py ab-gate`（或 `evolve.py run --ab-base-build`）：
   - **12 路确定性 `callgrind` 哨兵（`0.00%` 主频噪声）**：全量哨兵满足 `Ir Δ <= +0.5%` **且** `Dr+Dw Δ <= +0.5%`（防止“指令数降了但寄存器溢出/多压栈拖慢”的隐性劣化）；
   - **同核心正反交错 A/B 实测时延**：`median_ns` 与 `min_ns` 不得同时劣化超过 `+2.0%`；
   - **热运行时函数 ASM 栈帧/压栈审计**：任何 `stack_frame_bytes` 或 `callee_saved_pushes` 增长均须排查并消除，不得带伤合入。

---

## 三步自顶向下分析流程

### 第一步：按 APER 与 UPER 分别从基线直接排出 TOP 码流

使用一条命令直接按编码规则拆出两条独立赛道（与仓库 APER / UPER 物理隔离架构一致）：

```bash
python3 benches/evolve.py top --scene lte_urban_macro --resume-build --keep-tmp
```

该命令自动产出 4 张表：
1. **APER TOP 码流（S1AP / X2AP，`--outer-only` 纯外层）**：把外层 APER 编解码与内层嵌套 UPER 载荷彻底剥离，避免被 18–22 KB 的内层 `UE-EUTRA-Capability` 淹没。
2. **APER 常规中小包（`<= 1 KB`）高频码流**：确保日常 S1AP/X2AP 控制面消息不被大包遮蔽。
3. **UPER TOP 码流（LTE-RRC Uu 信道 + S1AP/X2AP 内层 `full - outer`）**：统一观察所有 UPER 热点。
4. **UPER 常规中小包（`<= 1 KB`）高频 LTE-RRC Uu 码流**：确保 `MeasurementReport`、`RRCConnectionReconfiguration`、`RRCConnectionSetup` 等高频日常信令清晰可见。

**排序指标（联合考虑贡献度与解析效率）**：
- **加权耗时占比**：$\text{Share}_i = \frac{\text{Hits}_i \times t_i}{\sum_j (\text{Hits}_j \times t_j)}$（Amdahl 上限）；
- **单位字节耗时**：$\text{ns/Byte}_i = t_i / B_{\text{wire},i}$（剔除包大小后的绝对解析效率）；
- **可优化空间估计**：$\text{EstSave}_i = \text{Hits}_i \times \max(0,\; t_i - B_{\text{wire},i} \times c_{\text{ref}})$（默认 $c_{\text{ref}} = 4.0\text{ ns/B}$，自动剔除“本来已经很快的大包”和“极少出现的超短包”）。

每条赛道从上述表中选取 **3–5 条加权贡献最大的 TOP 码流** + **1–2 条常规中小包（`<= 1 KB`）高频或高 `ns/B` 码流** 进入第二步。

---

### 第二步：对选出的每条 TOP 码流，4 步实测拆到函数与指令

对单条码流直接运行一条命令完成前 3 项实测：

```bash
# 例：分析纯 APER 外层解码
python3 benches/evolve.py inspect --msg s1ap_init_ctx_setup_apple_flagship --tier auto --op dec --outer-only --resume-build --keep-tmp

# 例：分析 UPER 全深度编码
python3 benches/evolve.py inspect --msg lte_rrc_ue_cap_info_apple_flagship --tier auto --op enc --resume-build --keep-tmp
```

按固定 4 步读取实测结果：
1. **多维对照定性**：
   - 对比 `Table` vs `Auto`：若两者几乎持平且 `ns/B` 很高，说明瓶颈在两档共有的运行时/布局/自动展开漏判；若差距大，说明表 VM 分发开销占主导；
   - 对比 `Decode` vs `Encode`：区分单向问题还是双向共同问题；
   - 对比 `SWAR` vs `AVX2`：判断热区是否真正命中 SIMD。
2. **ASN.1 结构统计（`vasn-tracer-cli --format json-spans`）**：
   - 查看 `SpanRole` 比特分布（`value`、`preamble`、`ext_marker`、`choice_index`、`length`、`alignment_pad`）以及出现次数最多的 ASN.1 类型，确认码流里到底在反复解析什么构造。
3. **函数级指令占比 + 缓存/分支实测（`valgrind`）**：
   - `callgrind --collect-atstart=no --toggle-collect=*vasn_profile_loop_*`（单条紧循环 `--only-msg`，0% 宿主机定时抖动、0% 启动加载噪声）：精确拿到排前 15 的函数 `Self Ir%` 与 `Ir/Byte`，直接分辨时间花在运行时原语（如 `BitReader::read_bits`、`decode_constrained_int`、`alloc_bytes`）、表引擎（`decode_struct_into_trusted`、`decode_field_trusted`、`flat_ie::*`）还是展开生成代码；
   - `cachegrind --cache-sim=yes --branch-sim=yes`（在无硬件 PMU 的 KVM 虚拟机内替代 `perf stat`；Valgrind 3.22+ 需显式加 `--cache-sim=yes`）：直接实测 `I1mr`（L1i 缺失）、`D1mr`/`D1mw`（L1d 读写缺失）、`LLd`、条件分支误预测 `Bcm` 与间接跳转误预测 `Bim`。
4. **双架构汇编与微架构流水线检查（`x86_64` + `aarch64`）**：
   - 对排前 1–3 的热函数同时检查 `objdump -d`（`x86_64`）与 `aarch64-linux-gnu-objdump -d`（`aarch64` NEON / SVE）：栈帧大小、寄存器溢出、多余 `memset`/`memcpy`、`addr % 32` 对齐、实际 SIMD 向量宽度；
   - 将核心循环片段输入 `llvm-mca`（`-mcpu=sapphirerapids` 与 `-mtriple=aarch64-unknown-linux-gnu -mcpu=neoverse-n2`），检查双架构的 IPC、关键依赖链和端口吞吐。

---

### 第三步：回扫全语料归纳通用结构规律，再进入单假设优化闭环

看完多条 APER / UPER TOP 码流后，**禁止只针对单条码流写特化补丁**，必须完成跨语料归因与排序：

1. **抽象为通用结构模式**：例如“覆盖写前调用了会清零的 `BumpArena::alloc_bytes`”、“UPER 非对齐 OpenType 编码退化为逐字节循环”、“`Auto` 启发式未覆盖高频 `SEQUENCE OF` 元素结构体”、“Table VM 缺失稀疏位图解码跳扫”等。
2. **回扫全部 126 条 LTE 语料与协议 Schema**：统计该模式命中的码流数、覆盖的加权耗时比例与涉及的协议类型数。
3. **收益过滤与排序**：
   - 剔除仅覆盖总耗时 3%–5% 且增加热路径复杂度的窄特例（吸取 `M6-B / UnitEnumRun` 教训）；
   - 优先选择**覆盖多类消息/多协议、同时利好 `table` 与 `auto`、对 `x86_64` 与 `aarch64` 均有效**的结构性优化；
   - 每次只带入 **1 个隔离假设**进入 `python3 benches/evolve.py run` 的 4 门验证闭环（双架构 `x86_64` + `qemu-aarch64` NEON/SVE + `tshark` + 35 项噪声感知 Pareto 门禁 + `docs/perf-ledger.md` 归档）。
