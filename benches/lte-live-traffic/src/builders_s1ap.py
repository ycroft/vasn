"""Complete 3GPP TS 36.413 S1AP (APER) live-network signaling builders.

Covers full LTE S1 control-plane lifecycle with genuine nested containers:
  - InitialUEMessage (Attach / ServiceRequest / TAU)
  - InitialContextSetupRequest (with REAL IE id=74 `UERadioCapability` carrying 0.8KB..18KB!)
  - InitialContextSetupResponse
  - UECapabilityInfoIndication (carrying REAL 0.8KB..18KB `UERadioCapability`!)
  - Paging, DownlinkNASTransport, UplinkNASTransport
  - E-RABSetupRequest (VoLTE QCI1 GBR), E-RABSetupResponse
  - UEContextReleaseRequest, UEContextReleaseCommand, UEContextReleaseComplete
  - PathSwitchRequest, PathSwitchRequestAcknowledge (for X2 HO)
  - HandoverRequired, HandoverRequest (with REAL `SourceeNB-ToTargeteNB-TransparentContainer`
    carrying `HandoverPreparationInformation` + full UE Cap!), HandoverRequestAcknowledge,
    HandoverCommand (with REAL `TargeteNB-ToSourceeNB-TransparentContainer` -> `HandoverCommand`),
    ENBStatusTransfer, HandoverNotify
  - S1SetupRequest (reference link-establishment baseline)
"""

from __future__ import annotations

from typing import Any


def _s1_qos(qci: int, prio: int, is_gbr: bool = False) -> dict[str, Any]:
    q: dict[str, Any] = {
        "qCI": qci,
        "allocationRetentionPriority": {
            "priorityLevel": prio,
            "pre-emptionCapability": "shall-not-trigger-pre-emption",
            "pre-emptionVulnerability": "not-pre-emptable" if is_gbr else "pre-emptable",
        },
    }
    if is_gbr:
        q["gbrQosInformation"] = {
            "e-RAB-MaximumBitrateDL": 256_000,
            "e-RAB-MaximumBitrateUL": 256_000,
            "e-RAB-GuaranteedBitrateDL": 64_000,
            "e-RAB-GuaranteedBitrateUL": 64_000,
        }
    return q


def _tla_ipv4(last_octet: int) -> str:
    return f"000010100001010000000001{last_octet & 0xFF:08b}"


def _tla_ipv6(last_octet: int) -> str:
    return "00100000000000010000110110111000" + "0" * 88 + f"{last_octet & 0xFF:08b}"


def build_s1ap_src_to_tgt_container(
    net: dict[str, Any],
    ho_prep_info_hex: str,
    num_erabs: int = 3,
) -> dict[str, Any]:
    """`SourceeNB-ToTargeteNB-TransparentContainer` embedding genuine `HandoverPreparationInformation`."""
    plmn = net["plmns"][0]["bcd_hex"]
    return {
        "rRC-Container": ho_prep_info_hex,
        "e-RABInformationList": [
            {
                "id": 78,
                "criticality": "ignore",
                "value": {"e-RAB-ID": 5 + i, "dL-Forwarding": "dL-Forwarding-proposed"},
            }
            for i in range(num_erabs)
        ],
        "targetCell-ID": {"pLMNidentity": plmn, "cell-ID": net["target_cell"]["cell_id_28b"]},
        "uE-HistoryInformation": [
            {
                "e-UTRAN-Cell": {
                    "global-Cell-ID": {"pLMNidentity": plmn, "cell-ID": net["serving_cell"]["cell_id_28b"]},
                    "cellType": {"cell-Size": "large"},
                    "time-UE-StayedInCell": 180,
                }
            },
            {
                "e-UTRAN-Cell": {
                    "global-Cell-ID": {"pLMNidentity": plmn, "cell-ID": f"0001001000110100010000010010"},
                    "cellType": {"cell-Size": "medium"},
                    "time-UE-StayedInCell": 95,
                }
            },
        ],
    }


def build_s1ap_tgt_to_src_container(ho_cmd_hex: str) -> dict[str, Any]:
    """`TargeteNB-ToSourceeNB-TransparentContainer` embedding genuine `HandoverCommand`."""
    return {"rRC-Container": ho_cmd_hex}


# ---------------------------------------------------------------------------
# S1AP PDUs
# ---------------------------------------------------------------------------

def build_s1ap_init_ue(net: dict[str, Any], kind: str = "sr") -> dict[str, Any]:
    plmn = net["plmns"][0]["bcd_hex"]
    if kind == "attach":
        nas = (
            "07417108091010103254769802E0E000200203D011271A8080211001000010"
            "810600000000830600000000000D00000A00"
        )
        cause = "mo-Signalling"
    elif kind == "tau":
        nas = "0748010BF664F00080013ACAFEBA5264F0001A2B5804E0E0C0403103E5E034"
        cause = "mo-Signalling"
    else:  # TS 24.301 §8.2.25 Service Request (0xC7=ServiceRequest+EMM, KSI+Seq=0x5F, shortMAC=0x1A2B)
        nas = "C75F1A2B"
        cause = "mo-Data"
    return {
        "initiatingMessage": {
            "procedureCode": 12,
            "criticality": "ignore",
            "value": {
                "protocolIEs": [
                    {"id": 8, "criticality": "reject", "value": 104857},
                    {"id": 26, "criticality": "reject", "value": nas},
                    {"id": 67, "criticality": "reject", "value": {"pLMNidentity": plmn, "tAC": net["serving_cell"]["tac_hex"]}},
                    {"id": 100, "criticality": "ignore", "value": {"pLMNidentity": plmn, "cell-ID": net["serving_cell"]["cell_id_28b"]}},
                    {"id": 134, "criticality": "ignore", "value": cause},
                    {"id": 96, "criticality": "reject", "value": {"mMEC": net["mme"]["mmec_hex"], "m-TMSI": net["mme"]["m_tmsi_hex"]}},
                    {
                        "id": 75,
                        "criticality": "reject",
                        "value": {
                            "pLMN-Identity": plmn,
                            "mME-Group-ID": net["mme"]["mmegi_hex"],
                            "mME-Code": net["mme"]["mmec_hex"],
                        },
                    },
                ]
            },
        }
    }


def build_s1ap_init_ctx_setup_req(
    net: dict[str, Any],
    ue_radio_cap_hex: str | None = None,
    num_erabs: int = 3,
) -> dict[str, Any]:
    """InitialContextSetupRequest with E-RABs + SecurityKey + optional REAL `UERadioCapability` (id=74)."""
    plmn = net["plmns"][0]["bcd_hex"]
    erabs = []
    for idx in range(num_erabs):
        qci = 5 if idx == 0 else (1 if idx == 1 else 9)
        is_gbr = qci == 1
        item: dict[str, Any] = {
            "e-RAB-ID": 5 + idx,
            "e-RABlevelQoSParameters": _s1_qos(qci, 2 + idx, is_gbr),
            "transportLayerAddress": _tla_ipv4(10 + idx) if idx % 2 == 0 else _tla_ipv6(20 + idx),
            "gTP-TEID": f"102030{idx + 1:02X}",
        }
        if idx == 0:
            item["nAS-PDU"] = (
                bytes([0x27, 0xA1, 0xB2, 0xC3, 0xD0, 0x01]) + bytes([(0x31 + j * 7) & 0xFF for j in range(36)])
            ).hex().upper()
        erabs.append({"id": 52, "criticality": "reject", "value": item})

    ies: list[dict[str, Any]] = [
        {"id": 0, "criticality": "reject", "value": 987654321},
        {"id": 8, "criticality": "reject", "value": 456789},
        {
            "id": 66,
            "criticality": "reject",
            "value": {"uEaggregateMaximumBitRateDL": 1_500_000_000, "uEaggregateMaximumBitRateUL": 300_000_000},
        },
        {"id": 24, "criticality": "reject", "value": erabs},
        {
            "id": 107,
            "criticality": "reject",
            "value": {"encryptionAlgorithms": "1110000000000000", "integrityProtectionAlgorithms": "1110000000000000"},
        },
        {"id": 73, "criticality": "reject", "value": "10110010" * 32},
    ]
    ies.append(
        {
            "id": 41,
            "criticality": "ignore",
            "value": {"servingPLMN": plmn, "equivalentPLMNs": [p["bcd_hex"] for p in net["plmns"][1:]]},
        }
    )
    if ue_radio_cap_hex:
        ies.append({"id": 74, "criticality": "ignore", "value": ue_radio_cap_hex})
    return {
        "initiatingMessage": {
            "procedureCode": 9,
            "criticality": "reject",
            "value": {"protocolIEs": ies},
        }
    }


def build_s1ap_init_ctx_setup_resp(num_erabs: int = 3) -> dict[str, Any]:
    erabs = [
        {
            "id": 50,
            "criticality": "ignore",
            "value": {
                "e-RAB-ID": 5 + i,
                "transportLayerAddress": _tla_ipv4(50 + i),
                "gTP-TEID": f"405060{i + 1:02X}",
            },
        }
        for i in range(num_erabs)
    ]
    return {
        "successfulOutcome": {
            "procedureCode": 9,
            "criticality": "reject",
            "value": {
                "protocolIEs": [
                    {"id": 0, "criticality": "ignore", "value": 987654321},
                    {"id": 8, "criticality": "ignore", "value": 456789},
                    {"id": 51, "criticality": "ignore", "value": erabs},
                ]
            },
        }
    }


def build_s1ap_ue_cap_info_ind(ue_radio_cap_hex: str) -> dict[str, Any]:
    """`UECapabilityInfoIndication` uploading full 0.8KB..18KB `UERadioCapability` to MME."""
    return {
        "initiatingMessage": {
            "procedureCode": 22,
            "criticality": "ignore",
            "value": {
                "protocolIEs": [
                    {"id": 0, "criticality": "reject", "value": 987654321},
                    {"id": 8, "criticality": "reject", "value": 456789},
                    {"id": 74, "criticality": "ignore", "value": ue_radio_cap_hex},
                ]
            },
        }
    }


def build_s1ap_paging(net: dict[str, Any]) -> dict[str, Any]:
    plmn = net["plmns"][0]["bcd_hex"]
    return {
        "initiatingMessage": {
            "procedureCode": 10,
            "criticality": "ignore",
            "value": {
                "protocolIEs": [
                    {"id": 80, "criticality": "ignore", "value": "0011001010"},
                    {
                        "id": 43,
                        "criticality": "ignore",
                        "value": {
                            "s-TMSI": {"mMEC": net["mme"]["mmec_hex"], "m-TMSI": net["mme"]["m_tmsi_hex"]}
                        },
                    },
                    {"id": 109, "criticality": "ignore", "value": "ps"},
                    {
                        "id": 46,
                        "criticality": "ignore",
                        "value": [
                            {
                                "id": 47,
                                "criticality": "ignore",
                                "value": {"tAI": {"pLMNidentity": plmn, "tAC": net["serving_cell"]["tac_hex"]}},
                            },
                            {
                                "id": 47,
                                "criticality": "ignore",
                                "value": {"tAI": {"pLMNidentity": plmn, "tAC": net["target_cell"]["tac_hex"]}},
                            },
                        ],
                    },
                ]
            },
        }
    }


def build_s1ap_dl_nas_transport() -> dict[str, Any]:
    nas = (bytes([0x27, 0xA1, 0xB2, 0xC3, 0xD4, 0x04]) + bytes([(0x55 + i * 7) & 0xFF for i in range(48)])).hex().upper()
    return {
        "initiatingMessage": {
            "procedureCode": 11,
            "criticality": "ignore",
            "value": {
                "protocolIEs": [
                    {"id": 0, "criticality": "reject", "value": 987654321},
                    {"id": 8, "criticality": "reject", "value": 456789},
                    {"id": 26, "criticality": "reject", "value": nas},
                ]
            },
        }
    }


def build_s1ap_ul_nas_transport(net: dict[str, Any]) -> dict[str, Any]:
    plmn = net["plmns"][0]["bcd_hex"]
    nas = (bytes([0x27, 0x3A, 0x7C, 0x91, 0x05, 0x02]) + bytes([(0x21 + i * 13) & 0xFF for i in range(36)])).hex().upper()
    return {
        "initiatingMessage": {
            "procedureCode": 13,
            "criticality": "ignore",
            "value": {
                "protocolIEs": [
                    {"id": 0, "criticality": "reject", "value": 987654321},
                    {"id": 8, "criticality": "reject", "value": 456789},
                    {"id": 26, "criticality": "reject", "value": nas},
                    {"id": 100, "criticality": "ignore", "value": {"pLMNidentity": plmn, "cell-ID": net["serving_cell"]["cell_id_28b"]}},
                    {"id": 67, "criticality": "ignore", "value": {"pLMNidentity": plmn, "tAC": net["serving_cell"]["tac_hex"]}},
                ]
            },
        }
    }


def build_s1ap_erab_setup_req() -> dict[str, Any]:
    """VoLTE QCI1 GBR dedicated bearer setup request."""
    nas = (bytes([0x27, 0x88, 0x99, 0xAA, 0xBB, 0x05]) + bytes([(0x13 + k * 9) & 0xFF for k in range(36)])).hex().upper()
    return {
        "initiatingMessage": {
            "procedureCode": 5,
            "criticality": "reject",
            "value": {
                "protocolIEs": [
                    {"id": 0, "criticality": "reject", "value": 987654321},
                    {"id": 8, "criticality": "reject", "value": 456789},
                    {
                        "id": 16,
                        "criticality": "reject",
                        "value": [
                            {
                                "id": 17,
                                "criticality": "reject",
                                "value": {
                                    "e-RAB-ID": 7,
                                    "e-RABlevelQoSParameters": _s1_qos(1, 2, True),
                                    "transportLayerAddress": _tla_ipv4(77),
                                    "gTP-TEID": "77889901",
                                    "nAS-PDU": nas,
                                },
                            }
                        ],
                    },
                ]
            },
        }
    }


def build_s1ap_erab_setup_resp() -> dict[str, Any]:
    return {
        "successfulOutcome": {
            "procedureCode": 5,
            "criticality": "reject",
            "value": {
                "protocolIEs": [
                    {"id": 0, "criticality": "ignore", "value": 987654321},
                    {"id": 8, "criticality": "ignore", "value": 456789},
                    {
                        "id": 28,
                        "criticality": "ignore",
                        "value": [
                            {
                                "id": 39,
                                "criticality": "ignore",
                                "value": {
                                    "e-RAB-ID": 7,
                                    "transportLayerAddress": _tla_ipv4(88),
                                    "gTP-TEID": "8899AA01",
                                },
                            }
                        ],
                    },
                ]
            },
        }
    }


def build_s1ap_ue_ctx_rel_req() -> dict[str, Any]:
    return {
        "initiatingMessage": {
            "procedureCode": 18,
            "criticality": "ignore",
            "value": {
                "protocolIEs": [
                    {"id": 0, "criticality": "reject", "value": 987654321},
                    {"id": 8, "criticality": "reject", "value": 456789},
                    {"id": 2, "criticality": "ignore", "value": {"radioNetwork": "user-inactivity"}},
                ]
            },
        }
    }


def build_s1ap_ue_ctx_rel_cmd() -> dict[str, Any]:
    return {
        "initiatingMessage": {
            "procedureCode": 23,
            "criticality": "reject",
            "value": {
                "protocolIEs": [
                    {
                        "id": 99,
                        "criticality": "reject",
                        "value": {"uE-S1AP-ID-pair": {"mME-UE-S1AP-ID": 987654321, "eNB-UE-S1AP-ID": 456789}},
                    },
                    {"id": 2, "criticality": "ignore", "value": {"radioNetwork": "user-inactivity"}},
                ]
            },
        }
    }


def build_s1ap_ue_ctx_rel_comp() -> dict[str, Any]:
    return {
        "successfulOutcome": {
            "procedureCode": 23,
            "criticality": "reject",
            "value": {
                "protocolIEs": [
                    {"id": 0, "criticality": "ignore", "value": 987654321},
                    {"id": 8, "criticality": "ignore", "value": 456789},
                ]
            },
        }
    }


def build_s1ap_path_switch_req(net: dict[str, Any], num_erabs: int = 3) -> dict[str, Any]:
    plmn = net["plmns"][0]["bcd_hex"]
    return {
        "initiatingMessage": {
            "procedureCode": 3,
            "criticality": "reject",
            "value": {
                "protocolIEs": [
                    {"id": 8, "criticality": "reject", "value": 512345},
                    {
                        "id": 22,
                        "criticality": "reject",
                        "value": [
                            {
                                "id": 23,
                                "criticality": "reject",
                                "value": {
                                    "e-RAB-ID": 5 + i,
                                    "transportLayerAddress": _tla_ipv4(100 + i),
                                    "gTP-TEID": f"BBCC00{i + 1:02X}",
                                },
                            }
                            for i in range(num_erabs)
                        ],
                    },
                    {"id": 88, "criticality": "reject", "value": 987654321},
                    {"id": 100, "criticality": "ignore", "value": {"pLMNidentity": plmn, "cell-ID": net["target_cell"]["cell_id_28b"]}},
                    {"id": 67, "criticality": "ignore", "value": {"pLMNidentity": plmn, "tAC": net["target_cell"]["tac_hex"]}},
                    {
                        "id": 107,
                        "criticality": "ignore",
                        "value": {"encryptionAlgorithms": "1110000000000000", "integrityProtectionAlgorithms": "1110000000000000"},
                    },
                ]
            },
        }
    }


def build_s1ap_path_switch_ack(num_erabs: int = 3) -> dict[str, Any]:
    return {
        "successfulOutcome": {
            "procedureCode": 3,
            "criticality": "reject",
            "value": {
                "protocolIEs": [
                    {"id": 0, "criticality": "ignore", "value": 987654321},
                    {"id": 8, "criticality": "ignore", "value": 512345},
                    {
                        "id": 95,
                        "criticality": "ignore",
                        "value": [
                            {
                                "id": 94,
                                "criticality": "ignore",
                                "value": {
                                    "e-RAB-ID": 5 + i,
                                    "transportLayerAddress": _tla_ipv4(120 + i),
                                    "gTP-TEID": f"DDEE00{i + 1:02X}",
                                },
                            }
                            for i in range(num_erabs)
                        ],
                    },
                    {
                        "id": 40,
                        "criticality": "reject",
                        "value": {"nextHopChainingCount": 2, "nextHopParameter": "01011010" * 32},
                    },
                ]
            },
        }
    }


def build_s1ap_ho_required(net: dict[str, Any], src_to_tgt_hex: str) -> dict[str, Any]:
    plmn = net["plmns"][0]["bcd_hex"]
    return {
        "initiatingMessage": {
            "procedureCode": 0,
            "criticality": "reject",
            "value": {
                "protocolIEs": [
                    {"id": 0, "criticality": "reject", "value": 987654321},
                    {"id": 8, "criticality": "reject", "value": 456789},
                    {"id": 1, "criticality": "reject", "value": "intralte"},
                    {"id": 2, "criticality": "ignore", "value": {"radioNetwork": "handover-desirable-for-radio-reason"}},
                    {
                        "id": 4,
                        "criticality": "reject",
                        "value": {
                            "targeteNB-ID": {
                                "global-ENB-ID": {
                                    "pLMNidentity": plmn,
                                    "eNB-ID": {"macroENB-ID": net["target_cell"]["enb_id_20b"]},
                                },
                                "selected-TAI": {"pLMNidentity": plmn, "tAC": net["target_cell"]["tac_hex"]},
                            }
                        },
                    },
                    {"id": 104, "criticality": "reject", "value": src_to_tgt_hex},
                ]
            },
        }
    }


def build_s1ap_ho_req(net: dict[str, Any], src_to_tgt_hex: str, num_erabs: int = 4) -> dict[str, Any]:
    plmn = net["plmns"][0]["bcd_hex"]
    erabs = [
        {
            "id": 27,
            "criticality": "reject",
            "value": {
                "e-RAB-ID": 5 + i,
                "transportLayerAddress": _tla_ipv6(16 + i),
                "gTP-TEID": f"AA5500{i + 1:02X}",
                "e-RABlevelQosParameters": _s1_qos(1 if i == 0 else (5 if i == 1 else 9), 2 + i, i == 0),
            },
        }
        for i in range(num_erabs)
    ]
    return {
        "initiatingMessage": {
            "procedureCode": 1,
            "criticality": "reject",
            "value": {
                "protocolIEs": [
                    {"id": 0, "criticality": "reject", "value": 987654321},
                    {"id": 1, "criticality": "reject", "value": "intralte"},
                    {"id": 2, "criticality": "ignore", "value": {"radioNetwork": "handover-desirable-for-radio-reason"}},
                    {
                        "id": 66,
                        "criticality": "reject",
                        "value": {"uEaggregateMaximumBitRateDL": 2_000_000_000, "uEaggregateMaximumBitRateUL": 500_000_000},
                    },
                    {"id": 53, "criticality": "reject", "value": erabs},
                    {"id": 104, "criticality": "reject", "value": src_to_tgt_hex},
                    {
                        "id": 107,
                        "criticality": "reject",
                        "value": {"encryptionAlgorithms": "1110000000000000", "integrityProtectionAlgorithms": "1110000000000000"},
                    },
                    {
                        "id": 40,
                        "criticality": "reject",
                        "value": {"nextHopChainingCount": 3, "nextHopParameter": "01011010" * 32},
                    },
                    {
                        "id": 75,
                        "criticality": "ignore",
                        "value": {
                            "pLMN-Identity": plmn,
                            "mME-Group-ID": net["mme"]["mmegi_hex"],
                            "mME-Code": net["mme"]["mmec_hex"],
                        },
                    },
                ]
            },
        }
    }


def build_s1ap_ho_req_ack(tgt_to_src_hex: str, num_erabs: int = 4) -> dict[str, Any]:
    admitted = [
        {
            "id": 20,
            "criticality": "ignore",
            "value": {
                "e-RAB-ID": 5 + i,
                "transportLayerAddress": _tla_ipv4(150 + i),
                "gTP-TEID": f"55AA00{i + 1:02X}",
            },
        }
        for i in range(num_erabs)
    ]
    return {
        "successfulOutcome": {
            "procedureCode": 1,
            "criticality": "reject",
            "value": {
                "protocolIEs": [
                    {"id": 0, "criticality": "ignore", "value": 987654321},
                    {"id": 8, "criticality": "ignore", "value": 512345},
                    {"id": 18, "criticality": "ignore", "value": admitted},
                    {"id": 123, "criticality": "reject", "value": tgt_to_src_hex},
                ]
            },
        }
    }


def build_s1ap_ho_cmd(tgt_to_src_hex: str) -> dict[str, Any]:
    return {
        "successfulOutcome": {
            "procedureCode": 0,
            "criticality": "reject",
            "value": {
                "protocolIEs": [
                    {"id": 0, "criticality": "reject", "value": 987654321},
                    {"id": 8, "criticality": "reject", "value": 456789},
                    {"id": 1, "criticality": "reject", "value": "intralte"},
                    {"id": 123, "criticality": "reject", "value": tgt_to_src_hex},
                ]
            },
        }
    }


def build_s1ap_enb_status_transfer(num_erabs: int = 3) -> dict[str, Any]:
    return {
        "initiatingMessage": {
            "procedureCode": 24,
            "criticality": "ignore",
            "value": {
                "protocolIEs": [
                    {"id": 0, "criticality": "reject", "value": 987654321},
                    {"id": 8, "criticality": "reject", "value": 456789},
                    {
                        "id": 90,
                        "criticality": "reject",
                        "value": {
                            "bearers-SubjectToStatusTransferList": [
                                {
                                    "id": 89,
                                    "criticality": "ignore",
                                    "value": {
                                        "e-RAB-ID": 5 + i,
                                        "uL-COUNTvalue": {"pDCP-SN": 1200 + i * 37, "hFN": 42},
                                        "dL-COUNTvalue": {"pDCP-SN": 2400 + i * 53, "hFN": 58},
                                    },
                                }
                                for i in range(num_erabs)
                            ]
                        },
                    },
                ]
            },
        }
    }


def build_s1ap_ho_notify(net: dict[str, Any]) -> dict[str, Any]:
    plmn = net["plmns"][0]["bcd_hex"]
    return {
        "initiatingMessage": {
            "procedureCode": 2,
            "criticality": "ignore",
            "value": {
                "protocolIEs": [
                    {"id": 0, "criticality": "reject", "value": 987654321},
                    {"id": 8, "criticality": "reject", "value": 512345},
                    {"id": 100, "criticality": "ignore", "value": {"pLMNidentity": plmn, "cell-ID": net["target_cell"]["cell_id_28b"]}},
                    {"id": 67, "criticality": "ignore", "value": {"pLMNidentity": plmn, "tAC": net["target_cell"]["tac_hex"]}},
                ]
            },
        }
    }


def build_s1ap_setup_req(net: dict[str, Any]) -> dict[str, Any]:
    plmn = net["plmns"][0]["bcd_hex"]
    return {
        "initiatingMessage": {
            "procedureCode": 17,
            "criticality": "reject",
            "value": {
                "protocolIEs": [
                    {
                        "id": 59,
                        "criticality": "reject",
                        "value": {
                            "pLMNidentity": plmn,
                            "eNB-ID": {"macroENB-ID": net["serving_cell"]["enb_id_20b"]},
                        },
                    },
                    {"id": 60, "criticality": "ignore", "value": net["serving_cell"]["enb_name"]},
                    {
                        "id": 64,
                        "criticality": "reject",
                        "value": [
                            {"tAC": net["serving_cell"]["tac_hex"], "broadcastPLMNs": [p["bcd_hex"] for p in net["plmns"]]},
                            {"tAC": net["target_cell"]["tac_hex"], "broadcastPLMNs": [p["bcd_hex"] for p in net["plmns"]]},
                        ],
                    },
                    {"id": 137, "criticality": "ignore", "value": "v128"},
                ]
            },
        }
    }
