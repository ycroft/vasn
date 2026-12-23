#!/usr/bin/env python3
"""LTE Live-Network Bitstream Corpus & Weighted Traffic Generator (`benches/lte-live-traffic/`).

Synthesizes 126 realistic 3GPP Rel-17 LTE Uu / InterNode / S1AP / X2AP (+ 4G-anchor EN-DC NR)
bitstreams across 4 classic UE capability profiles (Apple / Huawei / Xiaomi / Cat.4) using
parallel `vasn-tracer-cli encode`, and expands 3 live-network busy-hour traffic models into
deterministic weighted replay schedules.

Standalone zero-dep CLI; also invoked automatically with SHA-256 caching by `benches/evolve.py` (v2).

Subcommands:
  generate  Encode all 126 LTE bitstreams in parallel and export JSON / .hex / schedules / report.md.
  schedule  Compute traffic stats and a deterministic weighted replay schedule for a traffic JSON.
"""

from __future__ import annotations

import argparse
import json
import os
import sys
import time
from concurrent.futures import ThreadPoolExecutor, as_completed
from dataclasses import dataclass
from pathlib import Path
from typing import Any

TOOL_ROOT = Path(__file__).resolve().parent
sys.path.insert(0, str(TOOL_ROOT))

from src import builders_lte_rrc as lte_b
from src import builders_s1ap as s1_b
from src import builders_ue_cap as cap_b
from src import builders_x2ap as x2_b
from src.reporter import render_markdown_report
from src.scheduler import build_traffic_schedule
from src.vasn_bridge import VasnBridge


@dataclass
class StreamItem:
    key: str
    protocol: str  # "lte-rrc" | "s1ap" | "x2ap" | "nr-rrc"
    rule: str      # "uper" | "aper"
    root_type: str
    description: str
    hex_str: str
    ue_profile: str | None = None
    procedure_tags: list[str] | None = None


def size_bucket(n_bytes: int) -> str:
    if n_bytes < 32:
        return "tiny_<32B"
    if n_bytes < 256:
        return "small_32B_256B"
    if n_bytes < 1024:
        return "medium_256B_1KB"
    if n_bytes <= 8188:
        return "large_1KB_8KB"
    return "jumbo_>8KB"


def _write_studio_hex(path: Path, item: StreamItem) -> None:
    """Write a `.hex` file formatted cleanly for VASN Studio / `vasn-tracer-cli`."""
    path.parent.mkdir(parents=True, exist_ok=True)
    raw = bytes.fromhex(item.hex_str)
    hex_lines = [
        " ".join(f"{b:02X}" for b in raw[off : off + 16])
        for off in range(0, len(raw), 16)
    ]
    content = (
        f"# Protocol: {item.protocol}\n"
        f"# Rule: {item.rule.upper()}\n"
        f"# Root: {item.root_type}\n"
        f"# Key: {item.key}\n"
        f"# Bytes: {len(raw)}\n"
        f"# Description: {item.description}\n"
        + "\n".join(hex_lines)
        + "\n"
    )
    path.write_text(content)


def _run_wave(
    pool: ThreadPoolExecutor,
    bridge: VasnBridge,
    specs: dict[str, tuple[str, str, str, Any]],
) -> dict[str, str]:
    """Encode an independent dependency wave concurrently and return `{key: hex}`."""
    futs = {
        pool.submit(bridge.encode, proto, rule, root, val): key
        for key, (proto, rule, root, val) in specs.items()
    }
    return {futs[f]: f.result() for f in as_completed(futs)}


def build_all_streams(
    bridge: VasnBridge,
    net: dict[str, Any],
    ue_profiles: list[dict[str, Any]],
    *,
    workers: int = 4,
) -> list[StreamItem]:
    """Bottom-up 5-wave parallel encoding ensuring every nested container is 100% genuine."""
    enc: dict[str, str] = {}
    meta: dict[str, tuple[str, str, str, str, str | None, list[str]]] = {}
    # Order lists by section for deterministic canonical output order
    ue_order: list[str] = []
    rrc_order: list[str] = []
    s1_common_order: list[str] = []
    per_ue_s1x2_order: list[str] = []
    x2_common_order: list[str] = []

    def reg(
        order_list: list[str],
        wave: dict[str, tuple[str, str, str, Any]],
        key: str,
        protocol: str,
        rule: str,
        root_type: str,
        desc: str,
        val: Any,
        *,
        ue_profile: str | None = None,
        tags: list[str] | None = None,
    ) -> None:
        order_list.append(key)
        meta[key] = (protocol, rule, root_type, desc, ue_profile, tags or [])
        wave[key] = (protocol, rule, root_type, val)

    with ThreadPoolExecutor(max_workers=workers) as pool:
        # ── Wave 1: All independent leaf containers & common Uu / S1AP / X2AP PDUs ──
        w1: dict[str, tuple[str, str, str, Any]] = {}
        for prof in ue_profiles:
            uid = prof["id"]
            disp = prof["display_name"]
            if prof.get("include_late_non_crit_ext"):
                w1[f"_late_{uid}"] = (
                    "lte-rrc", "uper", "UE-EUTRA-Capability-v9a0-IEs",
                    cap_b.build_ue_eutra_cap_late_ext_v9a0(prof),
                )
            if prof.get("include_endc_mrdc"):
                meta[f"nr_ue_mrdc_cap_{uid}"] = (
                    "nr-rrc", "uper", "UE-MRDC-Capability",
                    f"EN-DC UE-MRDC-Capability eutra-nr container ({disp})",
                    uid, ["initial_attach", "endc"],
                )
                w1[f"nr_ue_mrdc_cap_{uid}"] = (
                    "nr-rrc", "uper", "UE-MRDC-Capability", cap_b.build_ue_mrdc_capability(prof)
                )
                meta[f"nr_ue_nr_cap_{uid}"] = (
                    "nr-rrc", "uper", "UE-NR-Capability",
                    f"EN-DC UE-NR-Capability nr container ({disp})",
                    uid, ["initial_attach", "endc"],
                )
                w1[f"nr_ue_nr_cap_{uid}"] = (
                    "nr-rrc", "uper", "UE-NR-Capability", cap_b.build_ue_nr_capability(prof)
                )

        # Common LTE RRC Uu channels (26 messages)
        reg(rrc_order, w1, "lte_mib", "lte-rrc", "uper", "BCCH-BCH-Message", "LTE BCCH-BCH MIB (20MHz n100)", lte_b.build_lte_mib(net), tags=["broadcast"])
        reg(rrc_order, w1, "lte_sib1", "lte-rrc", "uper", "BCCH-DL-SCH-Message", "LTE BCCH-DL-SCH SIB1 (3 PLMNs, TDD B41)", lte_b.build_lte_sib1(net), tags=["broadcast"])
        reg(rrc_order, w1, "lte_si_sib2_3_5", "lte-rrc", "uper", "BCCH-DL-SCH-Message", "LTE BCCH-DL-SCH SystemInformation (SIB2 + SIB3 + SIB5 6 inter-freq)", lte_b.build_lte_si_sib2_3_5(net), tags=["broadcast"])
        reg(rrc_order, w1, "lte_pcch_paging", "lte-rrc", "uper", "PCCH-Message", "LTE PCCH Paging (6 S-TMSI records)", lte_b.build_lte_pcch_paging(net, 6), tags=["paging"])

        reg(rrc_order, w1, "lte_rrc_conn_req", "lte-rrc", "uper", "UL-CCCH-Message", "LTE UL-CCCH RRCConnectionRequest (S-TMSI, mo-Data)", lte_b.build_lte_rrc_conn_req(net, "mo-Data"), tags=["initial_attach", "service_request", "tau"])
        reg(rrc_order, w1, "lte_rrc_conn_setup", "lte-rrc", "uper", "DL-CCCH-Message", "LTE DL-CCCH RRCConnectionSetup (SRB1 + MAC + PhysicalConfigDedicated)", lte_b.build_lte_rrc_conn_setup(net), tags=["initial_attach", "service_request", "tau"])
        reg(rrc_order, w1, "lte_rrc_conn_setup_comp_attach", "lte-rrc", "uper", "UL-DCCH-Message", "LTE UL-DCCH RRCConnectionSetupComplete (Attach Request NAS)", lte_b.build_lte_rrc_conn_setup_comp(net, "attach"), tags=["initial_attach"])
        reg(rrc_order, w1, "lte_rrc_conn_setup_comp_sr", "lte-rrc", "uper", "UL-DCCH-Message", "LTE UL-DCCH RRCConnectionSetupComplete (Service Request NAS)", lte_b.build_lte_rrc_conn_setup_comp(net, "sr"), tags=["service_request"])
        reg(rrc_order, w1, "lte_rrc_conn_setup_comp_tau", "lte-rrc", "uper", "UL-DCCH-Message", "LTE UL-DCCH RRCConnectionSetupComplete (TAU Request NAS)", lte_b.build_lte_rrc_conn_setup_comp(net, "tau"), tags=["tau"])

        reg(rrc_order, w1, "lte_sec_mode_cmd", "lte-rrc", "uper", "DL-DCCH-Message", "LTE DL-DCCH SecurityModeCommand (EEA2+EIA2)", lte_b.build_lte_sec_mode_cmd(), tags=["initial_attach", "service_request"])
        reg(rrc_order, w1, "lte_sec_mode_comp", "lte-rrc", "uper", "UL-DCCH-Message", "LTE UL-DCCH SecurityModeComplete", lte_b.build_lte_sec_mode_comp(), tags=["initial_attach", "service_request"])
        reg(rrc_order, w1, "lte_ue_cap_enquiry", "lte-rrc", "uper", "DL-DCCH-Message", "LTE DL-DCCH UECapabilityEnquiry (Rel-16 w/ band filter + EN-DC + rrc-SegAllowed)", lte_b.build_lte_ue_cap_enquiry(True), tags=["initial_attach"])
        reg(rrc_order, w1, "lte_ul_info_transfer", "lte-rrc", "uper", "UL-DCCH-Message", "LTE UL-DCCH ULInformationTransfer (36B ciphered NAS)", lte_b.build_lte_ul_info_transfer(), tags=["initial_attach", "tau", "nas_transfer"])
        reg(rrc_order, w1, "lte_dl_info_transfer", "lte-rrc", "uper", "DL-DCCH-Message", "LTE DL-DCCH DLInformationTransfer (54B NAS)", lte_b.build_lte_dl_info_transfer(), tags=["initial_attach", "tau", "nas_transfer"])

        reg(rrc_order, w1, "lte_reconfig_init_drb", "lte-rrc", "uper", "DL-DCCH-Message", "LTE DL-DCCH RRCConnectionReconfiguration (SRB2 + 2 DRBs + MeasConfig + PHY + NAS)", lte_b.build_lte_reconfig_init_drb(net), tags=["initial_attach", "service_request", "rrc_reest_success"])
        reg(rrc_order, w1, "lte_reconfig_ca_scell", "lte-rrc", "uper", "DL-DCCH-Message", "LTE DL-DCCH RRCConnectionReconfiguration (4CC CA: 3 SCells v1020 + 4x4 MIMO + MeasConfig)", lte_b.build_lte_reconfig_ca_scell(net), tags=["connected_meas_and_ca"])
        reg(rrc_order, w1, "lte_reconfig_ho_cmd", "lte-rrc", "uper", "DL-DCCH-Message", "LTE DL-DCCH RRCConnectionReconfiguration (HO: mobilityControlInfo + securityConfigHO + PHY)", lte_b.build_lte_reconfig_ho_cmd(net), tags=["intra_enb_ho", "x2_handover", "s1_handover"])
        reg(rrc_order, w1, "lte_reconfig_volte_drb", "lte-rrc", "uper", "DL-DCCH-Message", "LTE DL-DCCH RRCConnectionReconfiguration (VoLTE QCI1 UM-RLC + RoHC DRB)", lte_b.build_lte_reconfig_volte_drb(net), tags=["dedicated_erab_volte"])
        reg(rrc_order, w1, "lte_reconfig_comp", "lte-rrc", "uper", "UL-DCCH-Message", "LTE UL-DCCH RRCConnectionReconfigurationComplete", lte_b.build_lte_reconfig_comp(), tags=["initial_attach", "service_request", "connected_meas_and_ca", "intra_enb_ho", "x2_handover", "s1_handover"])

        reg(rrc_order, w1, "lte_meas_rpt_a3", "lte-rrc", "uper", "UL-DCCH-Message", "LTE UL-DCCH MeasurementReport (Event A3: PCell + 8 EUTRA neighbors + CGI)", lte_b.build_lte_meas_rpt_a3(net), tags=["connected_meas_and_ca", "intra_enb_ho", "x2_handover", "s1_handover"])
        reg(rrc_order, w1, "lte_meas_rpt_b1_nr", "lte-rrc", "uper", "UL-DCCH-Message", "LTE UL-DCCH MeasurementReport (EN-DC Event B1: 4 NR neighbor cells)", lte_b.build_lte_meas_rpt_b1_nr(net), tags=["sgnb_addition", "endc"])
        reg(rrc_order, w1, "lte_rrc_release", "lte-rrc", "uper", "DL-DCCH-Message", "LTE DL-DCCH RRCConnectionRelease (Redirect + 4-freq IdleModeMobilityControlInfo)", lte_b.build_lte_rrc_release(net), tags=["ue_context_release"])

        reg(rrc_order, w1, "lte_reest_req", "lte-rrc", "uper", "UL-CCCH-Message", "LTE UL-CCCH RRCConnectionReestablishmentRequest (handoverFailure)", lte_b.build_lte_reest_req(net), tags=["rrc_reest_success", "rrc_reest_reject"])
        reg(rrc_order, w1, "lte_reest", "lte-rrc", "uper", "DL-CCCH-Message", "LTE DL-CCCH RRCConnectionReestablishment (SRB1 + MAC + PHY + NCC)", lte_b.build_lte_reest(), tags=["rrc_reest_success"])
        reg(rrc_order, w1, "lte_reest_comp", "lte-rrc", "uper", "UL-DCCH-Message", "LTE UL-DCCH RRCConnectionReestablishmentComplete", lte_b.build_lte_reest_comp(), tags=["rrc_reest_success"])
        reg(rrc_order, w1, "lte_reest_rej", "lte-rrc", "uper", "DL-CCCH-Message", "LTE DL-CCCH RRCConnectionReestablishmentReject", lte_b.build_lte_reest_rej(), tags=["rrc_reest_reject"])

        # Common S1AP (18 independent + 2 HO command/ack placed in order below)
        reg(s1_common_order, w1, "s1ap_setup_req", "s1ap", "aper", "S1AP-PDU", "S1AP S1SetupRequest (reference link setup)", s1_b.build_s1ap_setup_req(net), tags=["link_setup"])
        reg(s1_common_order, w1, "s1ap_init_ue_attach", "s1ap", "aper", "S1AP-PDU", "S1AP InitialUEMessage (Attach Request NAS)", s1_b.build_s1ap_init_ue(net, "attach"), tags=["initial_attach"])
        reg(s1_common_order, w1, "s1ap_init_ue_sr", "s1ap", "aper", "S1AP-PDU", "S1AP InitialUEMessage (Service Request NAS)", s1_b.build_s1ap_init_ue(net, "sr"), tags=["service_request"])
        reg(s1_common_order, w1, "s1ap_init_ue_tau", "s1ap", "aper", "S1AP-PDU", "S1AP InitialUEMessage (TAU Request NAS)", s1_b.build_s1ap_init_ue(net, "tau"), tags=["tau"])
        reg(s1_common_order, w1, "s1ap_init_ctx_setup_no_cap", "s1ap", "aper", "S1AP-PDU", "S1AP InitialContextSetupRequest (cold Attach, no cached UERadioCapability)", s1_b.build_s1ap_init_ctx_setup_req(net, None, 3), tags=["initial_attach"])
        reg(s1_common_order, w1, "s1ap_init_ctx_setup_resp", "s1ap", "aper", "S1AP-PDU", "S1AP InitialContextSetupResponse (3 E-RABs)", s1_b.build_s1ap_init_ctx_setup_resp(3), tags=["initial_attach", "service_request"])
        reg(s1_common_order, w1, "s1ap_paging", "s1ap", "aper", "S1AP-PDU", "S1AP Paging (S-TMSI + 2 TAIs)", s1_b.build_s1ap_paging(net), tags=["paging"])
        reg(s1_common_order, w1, "s1ap_dl_nas_transport", "s1ap", "aper", "S1AP-PDU", "S1AP DownlinkNASTransport (54B NAS)", s1_b.build_s1ap_dl_nas_transport(), tags=["initial_attach", "tau", "nas_transfer"])
        reg(s1_common_order, w1, "s1ap_ul_nas_transport", "s1ap", "aper", "S1AP-PDU", "S1AP UplinkNASTransport (36B NAS + CGI + TAI)", s1_b.build_s1ap_ul_nas_transport(net), tags=["initial_attach", "tau", "nas_transfer"])
        reg(s1_common_order, w1, "s1ap_erab_setup_req", "s1ap", "aper", "S1AP-PDU", "S1AP E-RABSetupRequest (VoLTE QCI1 GBR)", s1_b.build_s1ap_erab_setup_req(), tags=["dedicated_erab_volte"])
        reg(s1_common_order, w1, "s1ap_erab_setup_resp", "s1ap", "aper", "S1AP-PDU", "S1AP E-RABSetupResponse", s1_b.build_s1ap_erab_setup_resp(), tags=["dedicated_erab_volte"])
        reg(s1_common_order, w1, "s1ap_ue_ctx_rel_req", "s1ap", "aper", "S1AP-PDU", "S1AP UEContextReleaseRequest (user-inactivity)", s1_b.build_s1ap_ue_ctx_rel_req(), tags=["ue_context_release"])
        reg(s1_common_order, w1, "s1ap_ue_ctx_rel_cmd", "s1ap", "aper", "S1AP-PDU", "S1AP UEContextReleaseCommand", s1_b.build_s1ap_ue_ctx_rel_cmd(), tags=["ue_context_release", "s1_handover"])
        reg(s1_common_order, w1, "s1ap_ue_ctx_rel_comp", "s1ap", "aper", "S1AP-PDU", "S1AP UEContextReleaseComplete", s1_b.build_s1ap_ue_ctx_rel_comp(), tags=["ue_context_release", "s1_handover"])
        reg(s1_common_order, w1, "s1ap_path_switch_req", "s1ap", "aper", "S1AP-PDU", "S1AP PathSwitchRequest (X2 HO completion, 3 E-RABs)", s1_b.build_s1ap_path_switch_req(net, 3), tags=["x2_handover"])
        reg(s1_common_order, w1, "s1ap_path_switch_ack", "s1ap", "aper", "S1AP-PDU", "S1AP PathSwitchRequestAcknowledge (3 E-RABs + SecurityContext)", s1_b.build_s1ap_path_switch_ack(3), tags=["x2_handover"])
        # Reserve slots for s1ap_ho_req_ack & s1ap_ho_cmd (encoded in Wave 4)
        s1_common_order.extend(["s1ap_ho_req_ack", "s1ap_ho_cmd"])
        reg(s1_common_order, w1, "s1ap_enb_status_transfer", "s1ap", "aper", "S1AP-PDU", "S1AP ENBStatusTransfer (3 E-RABs PDCP COUNT)", s1_b.build_s1ap_enb_status_transfer(3), tags=["s1_handover"])
        reg(s1_common_order, w1, "s1ap_ho_notify", "s1ap", "aper", "S1AP-PDU", "S1AP HandoverNotify (Target CGI + TAI)", s1_b.build_s1ap_ho_notify(net), tags=["s1_handover"])

        # Common X2AP independent PDUs + CG-Config leaf
        reg(x2_common_order, w1, "x2ap_setup_req", "x2ap", "aper", "X2AP-PDU", "X2AP X2SetupRequest (TDD B41 serving cell)", x2_b.build_x2ap_setup_req(net), tags=["link_setup"])
        x2_common_order.append("x2ap_ho_req_ack")
        reg(x2_common_order, w1, "x2ap_sn_status_transfer", "x2ap", "aper", "X2AP-PDU", "X2AP SNStatusTransfer (3 E-RABs PDCP COUNT)", x2_b.build_x2ap_sn_status_transfer(3), tags=["x2_handover"])
        reg(x2_common_order, w1, "x2ap_ue_ctx_release", "x2ap", "aper", "X2AP-PDU", "X2AP UEContextRelease (X2 HO completion)", x2_b.build_x2ap_ue_ctx_release(), tags=["x2_handover"])
        reg(x2_common_order, w1, "x2ap_rlf_indication", "x2ap", "aper", "X2AP-PDU", "X2AP RLFIndication (RRC Reestablishment cross-eNB RLF)", x2_b.build_x2ap_rlf_indication(net), tags=["rrc_reest_success", "rrc_reest_reject"])
        x2_common_order.extend(["x2ap_sgnb_add_req", "x2ap_sgnb_add_req_ack"])

        w1["_cg_cfg"] = ("nr-rrc", "uper", "CG-Config", {"criticalExtensions": {"c1": {"cg-Config": {}}}})

        enc.update(_run_wave(pool, bridge, w1))

        # ── Wave 2: Per-UE `UE-EUTRA-Capability`, `HandoverCommand`, NR RAT list ──
        w2: dict[str, tuple[str, str, str, Any]] = {}
        for prof in ue_profiles:
            uid = prof["id"]
            disp = prof["display_name"]
            late_hex = enc.get(f"_late_{uid}")
            meta[f"lte_ue_eutra_cap_{uid}"] = (
                "lte-rrc", "uper", "UE-EUTRA-Capability",
                f"LTE UE-EUTRA-Capability ({disp})",
                uid, ["initial_attach", "ue_capability"],
            )
            w2[f"lte_ue_eutra_cap_{uid}"] = (
                "lte-rrc", "uper", "UE-EUTRA-Capability",
                cap_b.build_ue_eutra_capability(prof, late_hex),
            )
        w2["_ho_cmd"] = (
            "lte-rrc", "uper", "HandoverCommand",
            lte_b.build_handover_command(enc["lte_reconfig_ho_cmd"]),
        )
        w2["_nr_rat_list"] = (
            "nr-rrc", "uper", "UE-CapabilityRAT-ContainerList",
            [
                {"rat-Type": "eutra-nr", "ue-CapabilityRAT-Container": enc["nr_ue_mrdc_cap_huawei_flagship"]},
                {"rat-Type": "nr", "ue-CapabilityRAT-Container": enc["nr_ue_nr_cap_huawei_flagship"]},
            ],
        )
        enc.update(_run_wave(pool, bridge, w2))

        # ── Wave 3: UECapabilityInformation (UL-DCCH + body), HandoverPrepInfo, S1/X2 HO containers ──
        w3: dict[str, tuple[str, str, str, Any]] = {}
        for prof in ue_profiles:
            uid = prof["id"]
            disp = prof["display_name"]
            eutra_hex = enc[f"lte_ue_eutra_cap_{uid}"]

            meta[f"lte_ue_cap_info_{uid}"] = (
                "lte-rrc", "uper", "UL-DCCH-Message",
                f"LTE UL-DCCH UECapabilityInformation pure-LTE ({disp})",
                uid, ["initial_attach"],
            )
            w3[f"lte_ue_cap_info_{uid}"] = (
                "lte-rrc", "uper", "UL-DCCH-Message",
                cap_b.build_ue_cap_info_ul_dcch(eutra_hex),
            )
            w3[f"_pure_cap_body_{uid}"] = (
                "lte-rrc", "uper", "UECapabilityInformation",
                cap_b.build_ue_cap_info_body(eutra_hex),
            )
            meta[f"lte_ho_prep_info_{uid}"] = (
                "lte-rrc", "uper", "HandoverPreparationInformation",
                f"LTE InterNode HandoverPreparationInformation pure-LTE ({disp})",
                uid, ["x2_handover", "s1_handover"],
            )
            w3[f"lte_ho_prep_info_{uid}"] = (
                "lte-rrc", "uper", "HandoverPreparationInformation",
                lte_b.build_handover_prep_info(net, eutra_hex),
            )

            if prof.get("include_endc_mrdc"):
                mrdc_hex = enc[f"nr_ue_mrdc_cap_{uid}"]
                nr_hex = enc[f"nr_ue_nr_cap_{uid}"]
                meta[f"lte_ue_cap_info_endc_{uid}"] = (
                    "lte-rrc", "uper", "UL-DCCH-Message",
                    f"LTE UL-DCCH UECapabilityInformation EN-DC multi-RAT ({disp})",
                    uid, ["initial_attach", "endc"],
                )
                w3[f"lte_ue_cap_info_endc_{uid}"] = (
                    "lte-rrc", "uper", "UL-DCCH-Message",
                    cap_b.build_ue_cap_info_ul_dcch(eutra_hex, mrdc_hex, nr_hex),
                )
                w3[f"_endc_cap_body_{uid}"] = (
                    "lte-rrc", "uper", "UECapabilityInformation",
                    cap_b.build_ue_cap_info_body(eutra_hex, mrdc_hex, nr_hex),
                )
                meta[f"lte_ho_prep_info_endc_{uid}"] = (
                    "lte-rrc", "uper", "HandoverPreparationInformation",
                    f"LTE InterNode HandoverPreparationInformation EN-DC multi-RAT ({disp})",
                    uid, ["x2_handover", "s1_handover", "endc"],
                )
                w3[f"lte_ho_prep_info_endc_{uid}"] = (
                    "lte-rrc", "uper", "HandoverPreparationInformation",
                    lte_b.build_handover_prep_info(net, eutra_hex, mrdc_hex, nr_hex),
                )

        w3["_s1_tgt_to_src"] = (
            "s1ap", "aper", "TargeteNB-ToSourceeNB-TransparentContainer",
            s1_b.build_s1ap_tgt_to_src_container(enc["_ho_cmd"]),
        )
        meta["x2ap_ho_req_ack"] = (
            "x2ap", "aper", "X2AP-PDU",
            "X2AP HandoverRequestAcknowledge (genuine HandoverCommand)",
            None, ["x2_handover"],
        )
        w3["x2ap_ho_req_ack"] = ("x2ap", "aper", "X2AP-PDU", x2_b.build_x2ap_ho_req_ack(enc["_ho_cmd"], 3))
        w3["_cg_cfg_info"] = (
            "nr-rrc", "uper", "CG-ConfigInfo",
            {"criticalExtensions": {"c1": {"cg-ConfigInfo": {"ue-CapabilityInfo": enc["_nr_rat_list"]}}}},
        )
        meta["x2ap_sgnb_add_req_ack"] = (
            "x2ap", "aper", "X2AP-PDU",
            "X2AP SgNBAdditionRequestAcknowledge (EN-DC w/ NR CG-Config)",
            None, ["sgnb_addition", "endc"],
        )
        w3["x2ap_sgnb_add_req_ack"] = (
            "x2ap", "aper", "X2AP-PDU", x2_b.build_x2ap_sgnb_add_req_ack(enc["_cg_cfg"])
        )
        enc.update(_run_wave(pool, bridge, w3))

        # ── Wave 4: Rel-16 UL segments, S1AP capability/HO containers, X2AP HO & SgNB Req ──
        w4: dict[str, tuple[str, str, str, Any]] = {}
        for prof in ue_profiles:
            uid = prof["id"]
            disp = prof["display_name"]
            ue_order.append(f"lte_ue_eutra_cap_{uid}")
            ue_order.append(f"lte_ue_cap_info_{uid}")

            pure_uldcch = enc[f"lte_ue_cap_info_{uid}"]
            if len(pure_uldcch) // 2 > cap_b.LTE_PDCP_MAX_SDU_BYTES and prof.get("supports_r16_ul_segmentation"):
                segs = cap_b.build_ul_dedicated_message_segments_r16(pure_uldcch)
                for s_idx, seg_val in enumerate(segs):
                    skey = f"lte_ue_cap_info_{uid}_seg{s_idx}"
                    reg(
                        ue_order, w4, skey, "lte-rrc", "uper", "UL-DCCH-Message",
                        f"LTE UL-DCCH ULDedicatedMessageSegment-r16 #{s_idx+1}/{len(segs)} pure-LTE ({disp})",
                        seg_val, ue_profile=uid, tags=["initial_attach", "r16_segmentation"],
                    )
            ue_order.append(f"lte_ho_prep_info_{uid}")

            w4[f"_pure_s1_cap_{uid}"] = (
                "lte-rrc", "uper", "UERadioAccessCapabilityInformation",
                lte_b.build_ue_radio_access_cap_info(enc[f"_pure_cap_body_{uid}"]),
            )
            w4[f"_s1_src_tgt_pure_{uid}"] = (
                "s1ap", "aper", "SourceeNB-ToTargeteNB-TransparentContainer",
                s1_b.build_s1ap_src_to_tgt_container(net, enc[f"lte_ho_prep_info_{uid}"], 3),
            )
            meta[f"x2ap_ho_req_{uid}"] = (
                "x2ap", "aper", "X2AP-PDU",
                f"X2AP HandoverRequest w/ HandoverPreparationInformation pure-LTE ({disp})",
                uid, ["x2_handover"],
            )
            w4[f"x2ap_ho_req_{uid}"] = (
                "x2ap", "aper", "X2AP-PDU",
                x2_b.build_x2ap_ho_req(net, enc[f"lte_ho_prep_info_{uid}"], 3),
            )

            if prof.get("include_endc_mrdc"):
                ue_order.extend([f"nr_ue_mrdc_cap_{uid}", f"nr_ue_nr_cap_{uid}", f"lte_ue_cap_info_endc_{uid}"])
                endc_uldcch = enc[f"lte_ue_cap_info_endc_{uid}"]
                if len(endc_uldcch) // 2 > cap_b.LTE_PDCP_MAX_SDU_BYTES and prof.get("supports_r16_ul_segmentation"):
                    segs = cap_b.build_ul_dedicated_message_segments_r16(endc_uldcch)
                    for s_idx, seg_val in enumerate(segs):
                        skey = f"lte_ue_cap_info_endc_{uid}_seg{s_idx}"
                        reg(
                            ue_order, w4, skey, "lte-rrc", "uper", "UL-DCCH-Message",
                            f"LTE UL-DCCH ULDedicatedMessageSegment-r16 #{s_idx+1}/{len(segs)} EN-DC ({disp})",
                            seg_val, ue_profile=uid, tags=["initial_attach", "endc", "r16_segmentation"],
                        )
                ue_order.append(f"lte_ho_prep_info_endc_{uid}")

                w4[f"_endc_s1_cap_{uid}"] = (
                    "lte-rrc", "uper", "UERadioAccessCapabilityInformation",
                    lte_b.build_ue_radio_access_cap_info(enc[f"_endc_cap_body_{uid}"]),
                )
                w4[f"_s1_src_tgt_endc_{uid}"] = (
                    "s1ap", "aper", "SourceeNB-ToTargeteNB-TransparentContainer",
                    s1_b.build_s1ap_src_to_tgt_container(net, enc[f"lte_ho_prep_info_endc_{uid}"], 3),
                )
                meta[f"x2ap_ho_req_endc_{uid}"] = (
                    "x2ap", "aper", "X2AP-PDU",
                    f"X2AP HandoverRequest w/ EN-DC HandoverPreparationInformation ({disp})",
                    uid, ["x2_handover", "endc"],
                )
                w4[f"x2ap_ho_req_endc_{uid}"] = (
                    "x2ap", "aper", "X2AP-PDU",
                    x2_b.build_x2ap_ho_req(net, enc[f"lte_ho_prep_info_endc_{uid}"], 3),
                )

        meta["s1ap_ho_req_ack"] = (
            "s1ap", "aper", "S1AP-PDU",
            "S1AP HandoverRequestAcknowledge (genuine HandoverCommand container)",
            None, ["s1_handover"],
        )
        w4["s1ap_ho_req_ack"] = ("s1ap", "aper", "S1AP-PDU", s1_b.build_s1ap_ho_req_ack(enc["_s1_tgt_to_src"], 4))
        meta["s1ap_ho_cmd"] = (
            "s1ap", "aper", "S1AP-PDU",
            "S1AP HandoverCommand (genuine HandoverCommand container)",
            None, ["s1_handover"],
        )
        w4["s1ap_ho_cmd"] = ("s1ap", "aper", "S1AP-PDU", s1_b.build_s1ap_ho_cmd(enc["_s1_tgt_to_src"]))
        meta["x2ap_sgnb_add_req"] = (
            "x2ap", "aper", "X2AP-PDU",
            "X2AP SgNBAdditionRequest (EN-DC w/ NR CG-ConfigInfo)",
            None, ["sgnb_addition", "endc"],
        )
        w4["x2ap_sgnb_add_req"] = (
            "x2ap", "aper", "X2AP-PDU", x2_b.build_x2ap_sgnb_add_req(net, enc["_cg_cfg_info"])
        )
        enc.update(_run_wave(pool, bridge, w4))

        # ── Wave 5: Per-UE S1AP capability & handover PDUs (0.4KB..22KB) ──
        w5: dict[str, tuple[str, str, str, Any]] = {}
        for prof in ue_profiles:
            uid = prof["id"]
            disp = prof["display_name"]
            reg(
                per_ue_s1x2_order, w5, f"s1ap_init_ctx_setup_{uid}", "s1ap", "aper", "S1AP-PDU",
                f"S1AP InitialContextSetupRequest w/ UERadioCapability pure-LTE ({disp})",
                s1_b.build_s1ap_init_ctx_setup_req(net, enc[f"_pure_s1_cap_{uid}"], 3),
                ue_profile=uid, tags=["service_request"],
            )
            reg(
                per_ue_s1x2_order, w5, f"s1ap_ue_cap_info_ind_{uid}", "s1ap", "aper", "S1AP-PDU",
                f"S1AP UECapabilityInfoIndication pure-LTE ({disp})",
                s1_b.build_s1ap_ue_cap_info_ind(enc[f"_pure_s1_cap_{uid}"]),
                ue_profile=uid, tags=["initial_attach"],
            )
            reg(
                per_ue_s1x2_order, w5, f"s1ap_ho_required_{uid}", "s1ap", "aper", "S1AP-PDU",
                f"S1AP HandoverRequired w/ HandoverPreparationInformation pure-LTE ({disp})",
                s1_b.build_s1ap_ho_required(net, enc[f"_s1_src_tgt_pure_{uid}"]),
                ue_profile=uid, tags=["s1_handover"],
            )
            reg(
                per_ue_s1x2_order, w5, f"s1ap_ho_req_{uid}", "s1ap", "aper", "S1AP-PDU",
                f"S1AP HandoverRequest w/ HandoverPreparationInformation pure-LTE ({disp})",
                s1_b.build_s1ap_ho_req(net, enc[f"_s1_src_tgt_pure_{uid}"], 4),
                ue_profile=uid, tags=["s1_handover"],
            )
            per_ue_s1x2_order.append(f"x2ap_ho_req_{uid}")

            if prof.get("include_endc_mrdc"):
                reg(
                    per_ue_s1x2_order, w5, f"s1ap_init_ctx_setup_endc_{uid}", "s1ap", "aper", "S1AP-PDU",
                    f"S1AP InitialContextSetupRequest w/ EN-DC UERadioCapability ({disp})",
                    s1_b.build_s1ap_init_ctx_setup_req(net, enc[f"_endc_s1_cap_{uid}"], 3),
                    ue_profile=uid, tags=["service_request", "endc"],
                )
                reg(
                    per_ue_s1x2_order, w5, f"s1ap_ue_cap_info_ind_endc_{uid}", "s1ap", "aper", "S1AP-PDU",
                    f"S1AP UECapabilityInfoIndication EN-DC multi-RAT ({disp})",
                    s1_b.build_s1ap_ue_cap_info_ind(enc[f"_endc_s1_cap_{uid}"]),
                    ue_profile=uid, tags=["initial_attach", "endc"],
                )
                reg(
                    per_ue_s1x2_order, w5, f"s1ap_ho_required_endc_{uid}", "s1ap", "aper", "S1AP-PDU",
                    f"S1AP HandoverRequired w/ EN-DC HandoverPreparationInformation ({disp})",
                    s1_b.build_s1ap_ho_required(net, enc[f"_s1_src_tgt_endc_{uid}"]),
                    ue_profile=uid, tags=["s1_handover", "endc"],
                )
                reg(
                    per_ue_s1x2_order, w5, f"s1ap_ho_req_endc_{uid}", "s1ap", "aper", "S1AP-PDU",
                    f"S1AP HandoverRequest w/ EN-DC HandoverPreparationInformation ({disp})",
                    s1_b.build_s1ap_ho_req(net, enc[f"_s1_src_tgt_endc_{uid}"], 4),
                    ue_profile=uid, tags=["s1_handover", "endc"],
                )
                per_ue_s1x2_order.append(f"x2ap_ho_req_endc_{uid}")

        enc.update(_run_wave(pool, bridge, w5))

    full_order = ue_order + rrc_order + s1_common_order + per_ue_s1x2_order + x2_common_order
    items: list[StreamItem] = []
    for key in full_order:
        proto, rule, root_type, desc, ue_prof, tags = meta[key]
        items.append(
            StreamItem(
                key=key,
                protocol=proto,
                rule=rule,
                root_type=root_type,
                description=desc,
                hex_str=enc[key],
                ue_profile=ue_prof,
                procedure_tags=tags,
            )
        )
    return items


def cmd_generate(args: argparse.Namespace) -> int:
    t0 = time.monotonic()
    bridge = VasnBridge(
        vasn_bin=Path(args.vasn_bin) if args.vasn_bin else None,
        schemas_root=Path(args.schemas_root) if args.schemas_root else None,
    )
    net = json.loads((TOOL_ROOT / "config" / "network_lte_urban_cn.json").read_text())
    ue_profiles = json.loads((TOOL_ROOT / "config" / "ue_profiles.json").read_text())["profiles"]

    print(f"Encoding LTE live-traffic corpus in parallel (workers={args.workers})...")
    items = build_all_streams(bridge, net, ue_profiles, workers=args.workers)

    out_dir = Path(args.out_dir)
    streams_dir = out_dir / "streams"
    sched_dir = out_dir / "schedules"
    out_dir.mkdir(parents=True, exist_ok=True)
    sched_dir.mkdir(parents=True, exist_ok=True)

    ordered: list[dict[str, Any]] = []
    for it in items:
        n_bytes = len(it.hex_str) // 2
        ordered.append(
            {
                "key": it.key,
                "protocol": it.protocol,
                "rule": it.rule,
                "root_type": it.root_type,
                "ue_profile": it.ue_profile,
                "procedure_tags": it.procedure_tags or [],
                "description": it.description,
                "bytes": n_bytes,
                "size_bucket": size_bucket(n_bytes),
                "exceeds_lte_pdcp_8188b": n_bytes > cap_b.LTE_PDCP_MAX_SDU_BYTES,
                "triggers_x691_16k_frag": n_bytes >= 16384,
                "hex": it.hex_str,
            }
        )
        if not args.no_hex:
            _write_studio_hex(streams_dir / it.protocol / f"{it.key}.hex", it)

    corpus_path = out_dir / "corpus_lte_v2.json"
    corpus_path.write_text(json.dumps(ordered, indent=2) + "\n")

    schedules: dict[str, dict[str, Any]] = {}
    for tm_path in sorted((TOOL_ROOT / "config" / "traffic_models").glob("*.json")):
        tm = json.loads(tm_path.read_text())
        sched = build_traffic_schedule(tm, ordered, schedule_len=args.schedule_len)
        schedules[tm["name"]] = sched
        (sched_dir / f"{tm['name']}_schedule.json").write_text(json.dumps(sched, indent=2) + "\n")

    report_md = render_markdown_report(ordered, ue_profiles, schedules)
    (out_dir / "report.md").write_text(report_md)

    elapsed = time.monotonic() - t0
    over_8k = sum(1 for r in ordered if r["exceeds_lte_pdcp_8188b"])
    over_16k = sum(1 for r in ordered if r["triggers_x691_16k_frag"])
    max_rec = max(ordered, key=lambda r: r["bytes"])
    print(f"Generated {len(ordered)} bitstreams in {elapsed:.2f}s -> {out_dir}")
    print(f"  Range     : {min(r['bytes'] for r in ordered)} B .. {max_rec['bytes']:,} B ({max_rec['key']})")
    print(f"  Boundaries: >8,188 B = {over_8k} streams | >=16,384 B (X.691 frag) = {over_16k} streams")
    print(f"  Corpus    : {corpus_path}")
    print(f"  Report    : {out_dir / 'report.md'}")
    print(f"  Schedules : {sched_dir} ({len(schedules)} traffic models)")
    if not args.no_hex:
        print(f"  Hex files : {streams_dir} ({len(ordered)} files)")
    return 0


def cmd_schedule(args: argparse.Namespace) -> int:
    entries = json.loads(Path(args.corpus).read_text())
    tm = json.loads(Path(args.model).read_text())
    sched = build_traffic_schedule(tm, entries, schedule_len=args.count, seed=args.seed)
    if args.out:
        Path(args.out).write_text(json.dumps(sched, indent=2) + "\n")
    print(json.dumps({k: v for k, v in sched.items() if k != "schedules"}, indent=2))
    return 0


def main() -> int:
    default_workers = max(1, min(os.cpu_count() or 4, 8))
    ap = argparse.ArgumentParser(description="LTE Live-Network Bitstream & Weighted Traffic Generator")
    ap.add_argument("--vasn-bin", default=None, help="Path to vasn-tracer-cli binary")
    ap.add_argument("--schemas-root", default=None, help="Path to 3GPP ASN.1 schemas root")
    sub = ap.add_subparsers(dest="cmd", required=True)

    p_gen = sub.add_parser("generate", help="Generate all 126 LTE bitstreams in parallel + weighted schedules")
    p_gen.add_argument("--out-dir", default=str(TOOL_ROOT / "output"), help="Output directory")
    p_gen.add_argument("--schedule-len", type=int, default=1000, help="Replay schedule length per traffic model")
    p_gen.add_argument("--workers", type=int, default=default_workers, help="Parallel encoder worker count")
    p_gen.add_argument("--no-hex", action="store_true", help="Skip writing individual .hex files")
    p_gen.set_defaults(func=cmd_generate)

    p_sch = sub.add_parser("schedule", help="Compute weighted traffic schedule for a custom traffic model JSON")
    p_sch.add_argument("--corpus", default=str(TOOL_ROOT / "output" / "corpus_lte_v2.json"))
    p_sch.add_argument("--model", required=True)
    p_sch.add_argument("--count", type=int, default=1000)
    p_sch.add_argument("--seed", type=int, default=202604)
    p_sch.add_argument("--out", default=None)
    p_sch.set_defaults(func=cmd_schedule)

    args = ap.parse_args()
    return args.func(args)


if __name__ == "__main__":
    raise SystemExit(main())
