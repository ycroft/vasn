# `benches/lte-live-traffic` — LTE 现网真实话务比例码流生成器

为 `vasn` v2 性能自进化基线（[`benches/evolve.py`](../evolve.py)）提供底层语料的 **LTE 现网真实话务模型与 126 条全流程码流生成器**（同时保持零依赖独立 CLI，可脱离 `evolve.py` 单独运行与定制话务比例）：

- **全流程真实嵌套**：覆盖 LTE-RRC（Uu 全信道 + InterNode 容器）、S1AP（规范 IE 顺序、真嵌套 `UERadioCapability` 与 `SourceeNB-ToTargeteNB-TransparentContainer`）、X2AP（含 `HandoverPreparationInformation` 与 EN-DC `CG-ConfigInfo`）以及 4G 锚点 EN-DC NR 能力容器，所有构造器均已通过 `vasn` 全深度往返与 Wireshark `tshark 4.2.2` 126/126 零告警校验；
- **四类经典终端画像**：Apple 旗舰（纯 LTE 17.9 KB / EN-DC 21.5~22.0 KB，触发 Rel-16 分段与 X.691 ≥16K 分片）、华为旗舰（10.7~13.4 KB）、小米旗舰（8.6~11.0 KB）及 LTE Cat.4 对照组（159~665 B）；
- **三套现网话务比例模型**：城区综合宏站（X2:S1 = 81:19）、高速/跨厂家边界、4G 锚点 EN-DC，可一键展开确定性 1,000 条加权回放序列；
- **零产物入库、秒级按需生成与哈希缓存**：仓库仅保留源码与 JSON 配置（16 个文件，~240 KB），`output/` 已列入 `.gitignore`；4 核并发编码约 **4 秒**即可产出全套码流与调度序列，`benches/evolve.py` 自动按 SHA-256 缓存在 `/tmp/vasn_evolve_traffic_cache/` 中（冷生成 ~4 秒，热复用 0 秒），且**无任何第三方依赖或 `tshark` 依赖**。

---

## 目录结构

```text
benches/lte-live-traffic/
├── .gitignore                         # 忽略 output/（码流按需生成，不上库）
├── lte_corpus_gen.py                  # 主命令行工具 (generate / schedule)
├── config/
│   ├── network_lte_urban_cn.json      # 城区多频段宏站 + 核心网参数 (PLMN/TDD+FDD/CA/VoLTE)
│   ├── ue_profiles.json               # 4 类经典终端能力画像 (Apple / Huawei / Xiaomi / Cat.4)
│   └── traffic_models/
│       ├── lte_urban_macro.json       # 城区综合忙时模型 (64 流程/UE/BH，X2:S1 = 81:19)
│       ├── lte_high_mobility.json     # 高速/跨厂家边界模型 (高切换、高 S1 切换、高重建)
│       └── lte_endc_anchor.json       # 4G 锚点 EN-DC 模型 (10KB-22KB 多 RAT 能力 + SgNB 增配)
└── src/
    ├── vasn_bridge.py                 # 自动发现仓内 `vasn-tracer-cli` 与 3GPP Rel-17 ASN.1 规范
    ├── builders_ue_cap.py             # Rel-16/17 UE-EUTRA / UE-MRDC / UE-NR 能力与 Rel-16 分段构建器
    ├── builders_lte_rrc.py            # LTE RRC 全信道 (BCCH/PCCH/CCCH/DCCH) + InterNode 容器构建器
    ├── builders_s1ap.py               # S1AP 全生命周期信令构建器
    ├── builders_x2ap.py               # X2AP 站间切换 / RLF 重建 / SgNB 增配信令构建器
    ├── scheduler.py                   # 话务比例展开器与确定性加权回放序列生成器
    └── reporter.py                    # Markdown 体积与话务占比统计报告生成器
```

---

## 快速使用（在 `vasn` 仓库根目录执行）

### 1. 首次构建 `vasn-tracer-cli`（仅需一次）
```bash
cargo build --release -p vasn-tracer-cli
```

### 2. 秒级并发生成全套 126 条码流与 3 套话务回放序列
```bash
python3 benches/lte-live-traffic/lte_corpus_gen.py generate
```
常用参数：
- `--workers N`：并发编码线程数（默认自动取 CPU 核数，上限 8）
- `--no-hex`：仅生成 `corpus_lte_v2.json`、`schedules/*.json` 与 `report.md`，跳过单条 `.hex` 写出
- `--out-dir <path>`：自定义输出目录（默认 `benches/lte-live-traffic/output/`）

生成产物位于 `benches/lte-live-traffic/output/`（已被 `.gitignore` 忽略）：
- `corpus_lte_v2.json`：全量 126 条码流（含 Hex、字节大小、分桶与 8K/16K 边界标记）
- `schedules/*_schedule.json`：三大现网话务模型的 1,000 条确定性加权回放序列
- `streams/{lte-rrc,s1ap,x2ap,nr-rrc}/*.hex`：单条 `.hex` 文件（可直接拖入 VASN Studio）
- `report.md`：终端画像体积、三接口/流程/包长分桶的条数占比 vs 字节占比统计报告

### 3. 修改现网话务比例后单独重算加权序列
```bash
python3 benches/lte-live-traffic/lte_corpus_gen.py schedule \
  --model benches/lte-live-traffic/config/traffic_models/lte_urban_macro.json \
  --count 1000 \
  --out benches/lte-live-traffic/output/schedules/custom_schedule.json
```
