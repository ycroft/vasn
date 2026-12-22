"""Markdown summary report renderer for the generated LTE live-traffic corpus."""

from __future__ import annotations

from datetime import datetime, timezone
from typing import Any


def render_markdown_report(
    corpus_entries: list[dict[str, Any]],
    ue_profiles: list[dict[str, Any]],
    schedules: dict[str, dict[str, Any]],
) -> str:
    now = datetime.now(timezone.utc).strftime("%Y-%m-%d %H:%M UTC")
    total_cnt = len(corpus_entries)
    by_proto: dict[str, list[dict[str, Any]]] = {}
    for e in corpus_entries:
        by_proto.setdefault(e["protocol"], []).append(e)

    max_entry = max(corpus_entries, key=lambda e: e["bytes"])
    over_8k = [e for e in corpus_entries if e["bytes"] > 8188]
    over_16k = [e for e in corpus_entries if e["bytes"] >= 16384]

    lines: list[str] = [
        "# LTE 现网话务比例码流基线统计报告",
        "",
        f"> **生成时间**：`{now}`  ",
        f"> **总计码流**：**{total_cnt} 条**（`lte-rrc`: {len(by_proto.get('lte-rrc', []))} 条 · `s1ap`: {len(by_proto.get('s1ap', []))} 条 · `x2ap`: {len(by_proto.get('x2ap', []))} 条 · `nr-rrc` EN-DC 容器: {len(by_proto.get('nr-rrc', []))} 条）  ",
        f"> **规模边界**：最小 `{min(e['bytes'] for e in corpus_entries)} B` · 最大 **`{max_entry['bytes']:,} B`**（`{max_entry['key']}`）· 超 8,188 B LTE PDCP 上限：**{len(over_8k)} 条** · 触发 X.691 ≥16,384 B 分片：**{len(over_16k)} 条**",
        "",
        "---",
        "",
        "## 1. 四类经典终端能力画像体积总览（纯 LTE 深度 CA vs 4G 锚点 EN-DC 多容器）",
        "",
        "| 终端画像 | 现网权重 | LTE 频段 | CA 组合 (r10 / Add-r11 / Red-r13) | 纯 `UE-EUTRA-Cap` | 纯 LTE `UECapInfo` | EN-DC `UECapInfo` (含 MRDC+NR) | 空口 Rel-16 分段 | S1AP `InitCtxSetup` (EN-DC) | X2AP `HOReq` (EN-DC) |",
        "| :--- | ---: | ---: | :---: | ---: | ---: | ---: | :---: | ---: | ---: |",
    ]

    by_key = {e["key"]: e for e in corpus_entries}
    for p in ue_profiles:
        uid = p["id"]
        eutra_sz = by_key.get(f"lte_ue_eutra_cap_{uid}", {}).get("bytes", 0)
        pure_sz = by_key.get(f"lte_ue_cap_info_{uid}", {}).get("bytes", 0)
        endc_sz = by_key.get(f"lte_ue_cap_info_endc_{uid}", {}).get("bytes", 0)
        pure_segs = [k for k in by_key if k.startswith(f"lte_ue_cap_info_{uid}_seg")]
        endc_segs = [k for k in by_key if k.startswith(f"lte_ue_cap_info_endc_{uid}_seg")]
        s1_endc = by_key.get(f"s1ap_init_ctx_setup_endc_{uid}", by_key.get(f"s1ap_init_ctx_setup_{uid}", {})).get("bytes", 0)
        x2_endc = by_key.get(f"x2ap_ho_req_endc_{uid}", by_key.get(f"x2ap_ho_req_{uid}", {})).get("bytes", 0)
        combos = f"{p['ca_combos_r10_count']} / {p['ca_combos_add_r11_count']} / {p['ca_combos_reduced_r13_count']}"
        if pure_segs or endc_segs:
            p_part = f"{len(pure_segs)}段" if pure_segs else "单包"
            e_part = f"{len(endc_segs)}段" if endc_segs else ("单包" if endc_sz else "—")
            seg_str = f"纯LTE {p_part} / EN-DC {e_part}"
        else:
            seg_str = "单包"
        endc_str = f"{endc_sz:,} B" if endc_sz else "—"
        lines.append(
            f"| **{p['display_name']}** (`{uid}`) | {p['market_share']*100:.0f}% | {len(p['lte_bands'])} | `{combos}` | {eutra_sz:,} B | {pure_sz:,} B | **{endc_str}** | {seg_str} | {s1_endc:,} B | {x2_endc:,} B |"
        )

    lines.extend(["", "---", "", "## 2. 现网话务模型加权分析（条数占比 vs 真实字节占比）", ""])
    for mname, sched in schedules.items():
        s = sched["summary"]
        lines.extend(
            [
                f"### 2.{list(schedules.keys()).index(mname)+1} `{mname}` — {sched['description']}",
                "",
                f"- **忙时到达率**：`{s['total_procedures_per_ue_bh']} 流程/UE/BH` → `{s['total_msgs_per_ue_bh']} 消息/UE/BH` → `{s['total_bytes_per_ue_bh']:,.0f} B/UE/BH`（加权均包长 **`{s['weighted_avg_bytes_per_msg']:.1f} B/msg`**）",
                "",
                "**三接口分布**：",
                "",
                "| 接口协议 | 消息数/UE/BH | 消息条数占比 | 字节量/UE/BH | **字节占比** | 加权均包长 |",
                "| :--- | ---: | ---: | ---: | ---: | ---: |",
            ]
        )
        for iface, ist in sched["interfaces"].items():
            lines.append(
                f"| `{iface}` | {ist['msgs_per_ue_bh']:.2f} | {ist['msg_share_pct']:.2f}% | {ist['bytes_per_ue_bh']:,.1f} B | **{ist['byte_share_pct']:.2f}%** | {ist['weighted_avg_bytes']:.1f} B |"
            )

        lines.extend(
            [
                "",
                "**流程维度分布**：",
                "",
                "| 现网流程 | 频率(次/UE/BH) | 流程占比 | 消息条数占比 | **字节占比** |",
                "| :--- | ---: | ---: | ---: | ---: |",
            ]
        )
        for pr in sched["procedures"]:
            lines.append(
                f"| {pr['name']} | {pr['rate_per_ue_bh']:.2f} | {pr['proc_share_pct']:.2f}% | {pr['msg_share_pct']:.2f}% | **{pr['byte_share_pct']:.2f}%** |"
            )

        lines.extend(
            [
                "",
                "**包长分桶分布（揭示“小包占条数、大包吃带宽/CPU”）**：",
                "",
                "| 包长分桶 | 消息条数占比 | **字节占比** |",
                "| :--- | ---: | ---: |",
            ]
        )
        for bname, bst in sched["size_buckets"].items():
            lines.append(f"| `{bname}` | {bst['msg_share_pct']:.2f}% | **{bst['byte_share_pct']:.2f}%** |")

        lines.extend(
            [
                "",
                "**Top-8 字节量贡献消息**：",
                "",
                "| 排名 | 消息 Key | 协议 | 单包字节 | 消息条数占比 | **字节占比** |",
                "| ---: | :--- | :--- | ---: | ---: | ---: |",
            ]
        )
        for rank, md in enumerate(sched["message_distribution"][:8], start=1):
            lines.append(
                f"| {rank} | `{md['key']}` | `{md['protocol']}` | {md['bytes']:,} B | {md['msg_share_pct']:.2f}% | **{md['byte_share_pct']:.2f}%** |"
            )
        lines.append("")

    lines.extend(
        [
            "---",
            "",
            "## 3. 全量生成码流明细",
            "",
            "| # | Key | 协议 | 规则 | 根类型 | 字节 | 分桶 | 特殊边界 | 说明 |",
            "| ---: | :--- | :--- | :--- | :--- | ---: | :--- | :--- | :--- |",
        ]
    )
    for idx, e in enumerate(corpus_entries, start=1):
        flags = []
        if e["exceeds_lte_pdcp_8188b"]:
            flags.append(">8188B")
        if e["triggers_x691_16k_frag"]:
            flags.append("≥16K分片")
        flag_str = ", ".join(flags) if flags else "—"
        lines.append(
            f"| {idx} | `{e['key']}` | `{e['protocol']}` | `{e['rule']}` | `{e['root_type']}` | {e['bytes']:,} B | `{e['size_bucket']}` | {flag_str} | {e['description']} |"
        )

    lines.append("")
    return "\n".join(lines)
