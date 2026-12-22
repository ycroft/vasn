"""Weighted Live-Network LTE Traffic Expander & Deterministic Replay Scheduler.

Maps `(traffic_model.json, corpus_entries)` ->
  - Exact expected message rates (msgs/UE/BH), message count share (%), and byte share (%)
  - Interface breakdown (`lte-rrc`, `s1ap`, `x2ap`), procedure breakdown, and UE-profile breakdown
  - Deterministic fixed-seed interleaved replay schedules (global + per-interface) of length `N`
    (default 1,000 messages) suitable for realistic L1i/L1d cache-pressure benchmarking.
"""

from __future__ import annotations

import random
from collections import defaultdict
from typing import Any


def _resolve_msg_keys(
    template: str,
    ue_id: str,
    corpus_by_key: dict[str, dict[str, Any]],
) -> list[str]:
    """Expand a message template like `lte_ue_cap_info_{UE}` into concrete corpus key(s).

    If an EN-DC UE capability exceeds LTE PDCP 8,188 B and Rel-16 segmentation entries
    (`{key}_seg0`, `{key}_seg1`, ...) exist, automatically emits the over-the-air segments
    when appropriate, or falls back gracefully for Cat.4 (no EN-DC -> pure LTE cap).
    """
    if "{UE}" not in template:
        if template in corpus_by_key:
            return [template]
        raise KeyError(f"Traffic model references unknown corpus key: {template!r}")

    concrete = template.replace("{UE}", ue_id)
    # Cat.4 does not support EN-DC multi-RAT; fall back from *_endc_lte_cat4_mid -> *_lte_cat4_mid
    if concrete not in corpus_by_key and "_endc_" in concrete:
        fallback = concrete.replace("_endc_", "_")
        if fallback in corpus_by_key:
            concrete = fallback

    # For Uu UECapabilityInformation that triggered Rel-16 segmentation, emit its OTA segments if present
    if concrete.startswith("lte_ue_cap_info_") and f"{concrete}_seg0" in corpus_by_key:
        segs = []
        idx = 0
        while f"{concrete}_seg{idx}" in corpus_by_key:
            segs.append(f"{concrete}_seg{idx}")
            idx += 1
        return segs

    if concrete not in corpus_by_key:
        raise KeyError(
            f"Traffic model template {template!r} for UE {ue_id!r} resolved to missing key {concrete!r}"
        )
    return [concrete]


def build_traffic_schedule(
    traffic_model: dict[str, Any],
    corpus_entries: list[dict[str, Any]],
    *,
    schedule_len: int = 1000,
    seed: int = 202604,
) -> dict[str, Any]:
    """Expand a traffic model into exact rate/byte statistics and deterministic replay schedules."""
    by_key = {e["key"]: e for e in corpus_entries}
    ue_shares: dict[str, float] = traffic_model["ue_shares"]
    total_ue_share = sum(ue_shares.values())
    if abs(total_ue_share - 1.0) > 1e-6:
        raise ValueError(f"ue_shares must sum to 1.0, got {total_ue_share:.6f}")

    msg_rate: dict[str, float] = defaultdict(float)
    proc_summary: list[dict[str, Any]] = []
    iface_msg_rate: dict[str, float] = defaultdict(float)
    iface_byte_rate: dict[str, float] = defaultdict(float)
    ue_byte_rate: dict[str, float] = defaultdict(float)
    bucket_msg_rate: dict[str, float] = defaultdict(float)
    bucket_byte_rate: dict[str, float] = defaultdict(float)

    total_proc_rate = sum(p["rate_per_ue_bh"] for p in traffic_model["procedures"])

    for proc in traffic_model["procedures"]:
        prate = float(proc["rate_per_ue_bh"])
        p_msgs_total = 0.0
        p_bytes_total = 0.0
        for ue_id, ue_w in ue_shares.items():
            eff_rate = prate * ue_w
            for tpl in proc["messages"]:
                keys = _resolve_msg_keys(tpl, ue_id, by_key)
                for k in keys:
                    entry = by_key[k]
                    b = entry["bytes"]
                    msg_rate[k] += eff_rate
                    p_msgs_total += eff_rate
                    p_bytes_total += eff_rate * b
                    iface_msg_rate[entry["protocol"]] += eff_rate
                    iface_byte_rate[entry["protocol"]] += eff_rate * b
                    ue_byte_rate[ue_id] += eff_rate * b
                    bucket_msg_rate[entry["size_bucket"]] += eff_rate
                    bucket_byte_rate[entry["size_bucket"]] += eff_rate * b

        proc_summary.append(
            {
                "id": proc["id"],
                "name": proc["name"],
                "rate_per_ue_bh": prate,
                "proc_share_pct": round(100.0 * prate / total_proc_rate, 2) if total_proc_rate else 0.0,
                "msgs_per_ue_bh": round(p_msgs_total, 2),
                "bytes_per_ue_bh": round(p_bytes_total, 1),
            }
        )

    total_msg_rate = sum(msg_rate.values())
    total_byte_rate = sum(msg_rate[k] * by_key[k]["bytes"] for k in msg_rate)

    # Enrich proc_summary with msg & byte percentages
    for ps in proc_summary:
        ps["msg_share_pct"] = round(100.0 * ps["msgs_per_ue_bh"] / total_msg_rate, 2) if total_msg_rate else 0.0
        ps["byte_share_pct"] = round(100.0 * ps["bytes_per_ue_bh"] / total_byte_rate, 2) if total_byte_rate else 0.0

    # Per-message distribution sorted by byte share descending
    msg_distribution = []
    for k, rate in msg_rate.items():
        e = by_key[k]
        brate = rate * e["bytes"]
        msg_distribution.append(
            {
                "key": k,
                "protocol": e["protocol"],
                "root_type": e["root_type"],
                "ue_profile": e.get("ue_profile"),
                "bytes": e["bytes"],
                "rate_per_ue_bh": round(rate, 4),
                "msg_share_pct": round(100.0 * rate / total_msg_rate, 3),
                "byte_share_pct": round(100.0 * brate / total_byte_rate, 3),
            }
        )
    msg_distribution.sort(key=lambda x: x["byte_share_pct"], reverse=True)

    # Build deterministic integer-weighted schedules (Hamilton / largest-remainder allocation)
    def make_schedule(subset_rates: dict[str, float], n: int, salt: int) -> list[str]:
        tot = sum(subset_rates.values())
        if tot <= 0 or n <= 0:
            return []
        exact = {k: (r / tot) * n for k, r in subset_rates.items()}
        counts = {k: int(v) for k, v in exact.items()}
        rem = n - sum(counts.values())
        for k, _ in sorted(exact.items(), key=lambda kv: kv[1] - int(kv[1]), reverse=True)[:rem]:
            counts[k] += 1
        seq: list[str] = []
        for k in sorted(counts):
            seq.extend([k] * counts[k])
        rng = random.Random(seed + salt)
        rng.shuffle(seq)
        return seq

    schedules = {
        "all_interfaces": make_schedule(msg_rate, schedule_len, 0),
        "lte-rrc": make_schedule(
            {k: r for k, r in msg_rate.items() if by_key[k]["protocol"] == "lte-rrc"}, schedule_len, 1
        ),
        "s1ap": make_schedule(
            {k: r for k, r in msg_rate.items() if by_key[k]["protocol"] == "s1ap"}, schedule_len, 2
        ),
        "x2ap": make_schedule(
            {k: r for k, r in msg_rate.items() if by_key[k]["protocol"] == "x2ap"}, schedule_len, 3
        ),
    }

    interface_stats = {}
    for iface in ("lte-rrc", "s1ap", "x2ap"):
        mr = iface_msg_rate.get(iface, 0.0)
        br = iface_byte_rate.get(iface, 0.0)
        interface_stats[iface] = {
            "msgs_per_ue_bh": round(mr, 2),
            "msg_share_pct": round(100.0 * mr / total_msg_rate, 2) if total_msg_rate else 0.0,
            "bytes_per_ue_bh": round(br, 1),
            "byte_share_pct": round(100.0 * br / total_byte_rate, 2) if total_byte_rate else 0.0,
            "weighted_avg_bytes": round(br / mr, 1) if mr > 0 else 0.0,
        }

    return {
        "model_name": traffic_model["name"],
        "description": traffic_model["description"],
        "ue_cap_mode": traffic_model.get("ue_cap_mode", "pure_lte"),
        "ue_shares": ue_shares,
        "schedule_len": schedule_len,
        "seed": seed,
        "summary": {
            "total_procedures_per_ue_bh": round(total_proc_rate, 2),
            "total_msgs_per_ue_bh": round(total_msg_rate, 2),
            "total_bytes_per_ue_bh": round(total_byte_rate, 1),
            "weighted_avg_bytes_per_msg": round(total_byte_rate / total_msg_rate, 1) if total_msg_rate else 0.0,
        },
        "interfaces": interface_stats,
        "ue_byte_share_pct": {
            u: round(100.0 * ue_byte_rate[u] / total_byte_rate, 2) if total_byte_rate else 0.0
            for u in ue_shares
        },
        "size_buckets": {
            b: {
                "msg_share_pct": round(100.0 * bucket_msg_rate[b] / total_msg_rate, 2) if total_msg_rate else 0.0,
                "byte_share_pct": round(100.0 * bucket_byte_rate[b] / total_byte_rate, 2) if total_byte_rate else 0.0,
            }
            for b in ("tiny_<32B", "small_32B_256B", "medium_256B_1KB", "large_1KB_8KB", "jumbo_>8KB")
            if bucket_msg_rate.get(b, 0.0) > 0
        },
        "procedures": proc_summary,
        "message_distribution": msg_distribution,
        "schedules": schedules,
    }
