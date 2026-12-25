# `vasn` 自顶向下性能分析方法论 (`docs/perf-analysis-methodology.md`)

> 配合 [`benches/EVOLVE_PROTOCOL.md`](../benches/EVOLVE_PROTOCOL.md) 与 `vasn-perf-evolve` Skill 使用。
> 目标：在不依赖猜测、不依赖手工 `--hot` 配置的前提下，从混合现网码流基线出发，高效定位 APER 与 UPER 的高收益**结构性性能瓶颈**。

---

## 核心原则

1. **只以开箱即用档位为基准**：主基线与优化目标固定为 **`Pure Table`（`--unroll none`）** 与 **`Auto-Unroll`（`--unroll auto`）**，不把手工配置 `hot = ...` 的 profile 纳入性能基线或门禁。
2. **只测编解码库本身**：基准定时环内严禁混入 `.clone()`、重复构建外层结构体、跨场景预测器残留或未展开的间接查表；每次新增测量前先确认被测耗时归属编解码库。
3. **先聚焦纯性能（时延与吞吐）**：不以内存放大倍率为前期排序指标；只有当实测数据显示内存分配/写零/缓存缺失直接拖慢执行时间时，才针对该热路径处理。
4. **先实证、后归因**：绝不根据宏观平均数（如单包大小或平均 Arena 字节）直接臆测缓存缺失或分支问题；所有瓶颈判断必须由 `callgrind`、`cachegrind --cache-sim=yes --branch-sim=yes`、`objdump` / `aarch64-linux-gnu-objdump` 与 `llvm-mca` 实测确认。
5. **唯一基线口径与严格两表验收（Mandatory）**：**每一次优化都不得比前一次已验收版本更差**（同时覆盖解码与编码、APER 与 UPER、`Auto` 与 `Table`、`AVX2+BMI2` 与 `SWAR`）。禁止拆分出多套口径（禁止单独列 8 路子集门禁表、跨机旧快照差值表或独立 Callgrind 基线表），统一通过 `python3 benches/evolve.py ab --base-build <prev_dir> --cand-build <cand_dir>`（别名 `ab-gate`）在**同一核心正反交错**（`[base, cand]` / `[cand, base]`）实测全量 35 项基准，最终报告**固定只出两张表**：
   - **表 1（全量性能表）**：覆盖全部 24 条业务场景/码流（3 场景 × 4 接口 × `table`/`auto`）+ 11 个 `vasn-simd` 微核，0 遗漏；任一指标 `median_ns` 与 `min_ns` 同时劣化超过 `+2.0%` 即触发自动复测并判定 `FAIL`；
   - **表 2（BIN 体积影响表）**：覆盖 6 个生成协议模块（`nm --print-size`）与 4 个链接可执行文件（`size -A`）的 `.text` / `.rodata` / 总计变化；
   - Valgrind `callgrind` / `cachegrind` 与 ASM 栈帧审计仅作为内部诊断工具（定位热点或核查单行回退根因），不作为独立基线表汇报。
6. **两手抓 + 持续审视向量化（核心优化准则）**：性能分析与优化必须**双轨并重**，不偏废任何一侧，并在全过程中持续检查 SIMD 可能性：
   - **热点是代码/运行时开销时 → 抓代码优化**：精简位流、Arena、约束整数、表引擎内部原语、已展开代码的指令/访存/分支/栈帧与寄存器溢出（同时覆盖 `x86_64` 与 `aarch64`）；
   - **热点是高频码表跳转/表驱动解释开销时 → 抓展开（Auto-Unroll）**：绝不忽略仍落在 `TableVm`（`decode_struct_into_trusted` / `encode_struct_from_trusted` / `decode_field_trusted` / `decode_choice_into_trusted` / `flat_ie::*`）的高频类型与循环体；通过反查具体调用方与 `CostModel` / 结构特化将高频表跳转展开消除（无须要求单次优化同时提速 `table` 与 `auto`，只要求对另一档严格不劣化）；
   - **时刻评估向量化（SIMD）可能性**：凡热点存在规整批量元素、连续位图/可选前缀、跨层定长位窗口、非对齐大块位移复制、字符集校验或 `ProtocolIE-ID` 批量匹配，必须优先评估能否下沉为 `NEON` / `SVE` / `AVX2` / `AVX-512` 向量化算子，避免长期停留在标量逐字段循环。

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
   - 对比 `Table` vs `Auto`：若两者接近且 `ns/B` 偏高，重点排查**高频码表跳转是否漏展开**或两档共有的运行时瓶颈；若差距大，说明已展开路径占主导，进一步核查剩余表跳转占比与已展开代码效率；
   - 对比 `Decode` vs `Encode`：区分单向问题还是双向共同问题；
   - 对比 `SWAR` vs `AVX2`：判断热区是否真正命中 SIMD，以及是否存在尚未向量化的规整批量模式。
2. **ASN.1 结构统计（`vasn-tracer-cli --format json-spans`）**：
   - 查看 `SpanRole` 比特分布（`value`、`preamble`、`ext_marker`、`choice_index`、`length`、`alignment_pad`）以及出现次数最多的 ASN.1 类型，确认码流里到底在反复解析什么构造。
3. **函数级三桶归因 + 缓存/分支实测（`valgrind`）**：
   - `callgrind --collect-atstart=no --toggle-collect=*vasn_profile_loop_*`（单条紧循环 `--only-msg`，0% 宿主机定时抖动、0% 启动加载噪声）：精确拿到排前 15 的函数 `Self Ir%` / `Incl Ir%` 与调用树，并**显式拆成三桶归因**：
     1. **高频码表跳转桶**：`vasn_codec_{aper,uper}::table::*` 占比多少？反查调用树精确锁定是**哪些具体 ASN.1 类型/循环体**仍在高频走 Table VM（评估展开收益与 BIN 代价）；
     2. **代码与运行时开销桶**：已展开生成代码、位流原语、`BumpArena`、约束整数、`memcpy`/清零、扩展跳扫各占多少（评估代码级精简收益）；
     3. **向量化（SIMD）潜力桶**：上述热点里是否存在连续位图、批量定长/定构 `SEQUENCE OF`、非对齐大块位复制、批量 IE 匹配等可用 `NEON`/`SVE`/`AVX2`/`AVX-512` 吞掉的规整数据流；
   - `cachegrind --cache-sim=yes --branch-sim=yes`（在无硬件 PMU 的 KVM 虚拟机内替代 `perf stat`；Valgrind 3.22+ 需显式加 `--cache-sim=yes`）：直接实测 `I1mr`（L1i 缺失）、`D1mr`/`D1mw`（L1d 读写缺失）、`LLd`、条件分支误预测 `Bcm` 与间接跳转误预测 `Bim`。
4. **双架构汇编与微架构流水线检查（`x86_64` + `aarch64`）**：
   - 对排前 1–3 的热函数同时检查 `objdump -d`（`x86_64`）与 `aarch64-linux-gnu-objdump -d`（`aarch64` NEON / SVE）：栈帧大小、寄存器溢出、多余 `memset`/`memcpy`、`addr % 32` 对齐、实际 SIMD 向量宽度；
   - 将核心循环片段输入 `llvm-mca`（`-mcpu=sapphirerapids` 与 `-mtriple=aarch64-unknown-linux-gnu -mcpu=neoverse-n2`），检查双架构的 IPC、关键依赖链和端口吞吐。

---

### 第三步：回扫全语料归纳通用结构规律，再进入单假设优化验证

看完多条 APER / UPER TOP 码流后，**禁止只针对单条码流写特化补丁**，必须完成跨语料归因与排序：

1. **按三类优化路径抽象通用模式**：
   - **表跳转展开类**：例如“高频中层 `SEQUENCE` / `CHOICE` / 扩展块 / `FlatIe` 非列表容器因 `CostModel` 或规则缺口未自动展开”；
   - **代码优化类**：例如“位流/约束整数/表引擎冷臂未外提、冗余清零、热路径寄存器溢出或低效分支”；
   - **向量化（SIMD）类**：例如“批量位图扫描、`>64b` 非对齐位复制、规整定构列表批量编解码或 `ProtocolIE-ID` 并行查找”。
2. **回扫全部 126 条 LTE 语料与协议 Schema**：统计该模式命中的码流数、覆盖的加权耗时比例与涉及的协议类型数。
3. **按真实收益（ROI）统一排序**：
   - 剔除仅覆盖总耗时 3%–5% 且增加热路径复杂度的窄特例（吸取 `M6-B / UnitEnumRun` 教训）；
   - **按实测端到端收益排序，代码优化、高频表跳转展开、SIMD 向量化统一竞优**（不因某项展开优化只加速 `auto` 而轻视它，也不因代码优化需改动运行时而回避它；只需确保对 `x86_64` 与 `aarch64` 均有利且满足严格单调不劣化门禁）；
   - 每次只带入 **1 个隔离假设**进入验证流程：先跑 `python3 benches/evolve.py ab --base-build <prev> --cand-build <cand> --build-cand` 获取全量 35 项两表报告（表 1 全量性能 + 表 2 BIN 体积），再跑 5 项合规门禁（`cargo test` + `clippy -D warnings` + `qemu-aarch64` NEON/SVE + `tshark`），最后归档至 `docs/perf-ledger.md`。
