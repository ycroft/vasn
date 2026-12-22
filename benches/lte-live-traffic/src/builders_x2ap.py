"""Complete 3GPP TS 36.423 X2AP (APER) live-network signaling builders.

Covers the dominant LTE inter-eNB X2 mobility, RRC reestablishment RLF, and EN-DC SgNB procedures:
  - HandoverRequest (embedding genuine `HandoverPreparationInformation` carrying 0.8KB..18KB UE Cap!)
  - HandoverRequestAcknowledge (embedding genuine `HandoverCommand`!)
  - SNStatusTransfer
  - UEContextRelease
  - RLFIndication (RRC Reestablishment cross-eNB RLF reporting)
  - X2SetupRequest (reference inter-eNB link setup)
  - SgNBAdditionRequest / SgNBAdditionRequestAcknowledge (optional 4G-anchor EN-DC scenario)
"""

from __future__ import annotations

from typing import Any


def _x2_tla_ipv4(last_octet: int) -> str:
    return f"000010100001010000000010{last_octet & 0xFF:08b}"


def _x2_qos(qci: int, prio: int, is_gbr: bool = False) -> dict[str, Any]:
    q: dict[str, Any] = {
        "qCI": qci,
        "allocationAndRetentionPriority": {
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


def build_x2ap_ho_req(
    net: dict[str, Any],
    ho_prep_info_hex: str,
    num_erabs: int = 3,
) -> dict[str, Any]:
    """X2AP HandoverRequest embedding genuine `HandoverPreparationInformation` in `rRC-Context`."""
    plmn = net["plmns"][0]["bcd_hex"]
    erabs = [
        {
            "id": 4,  # id-E-RABs-ToBeSetup-Item
            "criticality": "ignore",
            "value": {
                "e-RAB-ID": 5 + i,
                "e-RAB-Level-QoS-Parameters": _x2_qos(1 if i == 0 else (5 if i == 1 else 9), 2 + i, i == 0),
                "dL-Forwarding": "dL-forwardingProposed",
                "uL-GTPtunnelEndpoint": {
                    "transportLayerAddress": _x2_tla_ipv4(30 + i),
                    "gTP-TEID": f"112233{i + 1:02X}",
                },
            },
        }
        for i in range(num_erabs)
    ]
    return {
        "initiatingMessage": {
            "procedureCode": 0,  # id-handoverPreparation
            "criticality": "reject",
            "value": {
                "protocolIEs": [
                    {"id": 10, "criticality": "reject", "value": 1024},  # Old-eNB-UE-X2AP-ID
                    {"id": 5, "criticality": "ignore", "value": {"radioNetwork": "handover-desirable-for-radio-reasons"}},
                    {
                        "id": 11,  # TargetCell-ID
                        "criticality": "reject",
                        "value": {
                            "pLMN-Identity": plmn,
                            "eUTRANcellIdentifier": net["target_cell"]["cell_id_28b"],
                        },
                    },
                    {
                        "id": 23,  # GUMMEI-ID
                        "criticality": "reject",
                        "value": {
                            "gU-Group-ID": {
                                "pLMN-Identity": plmn,
                                "mME-Group-ID": net["mme"]["mmegi_hex"],
                            },
                            "mME-Code": net["mme"]["mmec_hex"],
                        },
                    },
                    {
                        "id": 14,  # UE-ContextInformation
                        "criticality": "reject",
                        "value": {
                            "mME-UE-S1AP-ID": 987654321,
                            "uESecurityCapabilities": {
                                "encryptionAlgorithms": "1110000000000000",
                                "integrityProtectionAlgorithms": "1110000000000000",
                            },
                            "aS-SecurityInformation": {
                                "key-eNodeB-star": "10101100" * 32,
                                "nextHopChainingCount": 2,
                            },
                            "uEaggregateMaximumBitRate": {
                                "uEaggregateMaximumBitRateDownlink": 1_500_000_000,
                                "uEaggregateMaximumBitRateUplink": 300_000_000,
                            },
                            "e-RABs-ToBeSetup-List": erabs,
                            "rRC-Context": ho_prep_info_hex,
                        },
                    },
                    {
                        "id": 15,  # UE-HistoryInformation
                        "criticality": "ignore",
                        "value": [
                            {
                                "e-UTRAN-Cell": {
                                    "global-Cell-ID": {
                                        "pLMN-Identity": plmn,
                                        "eUTRANcellIdentifier": net["serving_cell"]["cell_id_28b"],
                                    },
                                    "cellType": {"cell-Size": "large"},
                                    "time-UE-StayedInCell": 145,
                                }
                            }
                        ],
                    },
                ]
            },
        }
    }


def build_x2ap_ho_req_ack(ho_cmd_hex: str, num_erabs: int = 3) -> dict[str, Any]:
    """X2AP HandoverRequestAcknowledge embedding genuine `HandoverCommand`."""
    admitted = [
        {
            "id": 0,  # id-E-RABs-Admitted-Item
            "criticality": "ignore",
            "value": {
                "e-RAB-ID": 5 + i,
                "dL-GTP-TunnelEndpoint": {
                    "transportLayerAddress": _x2_tla_ipv4(60 + i),
                    "gTP-TEID": f"667788{i + 1:02X}",
                },
            },
        }
        for i in range(num_erabs)
    ]
    return {
        "successfulOutcome": {
            "procedureCode": 0,
            "criticality": "reject",
            "value": {
                "protocolIEs": [
                    {"id": 10, "criticality": "ignore", "value": 1024},
                    {"id": 9, "criticality": "ignore", "value": 2048},
                    {"id": 1, "criticality": "ignore", "value": admitted},
                    {"id": 12, "criticality": "ignore", "value": ho_cmd_hex},
                ]
            },
        }
    }


def build_x2ap_sn_status_transfer(num_erabs: int = 3) -> dict[str, Any]:
    return {
        "initiatingMessage": {
            "procedureCode": 4,  # id-snStatusTransfer
            "criticality": "ignore",
            "value": {
                "protocolIEs": [
                    {"id": 10, "criticality": "reject", "value": 1024},
                    {"id": 9, "criticality": "reject", "value": 2048},
                    {
                        "id": 18,  # id-E-RABs-SubjectToStatusTransfer-List
                        "criticality": "ignore",
                        "value": [
                            {
                                "id": 19,  # id-E-RABs-SubjectToStatusTransfer-Item
                                "criticality": "ignore",
                                "value": {
                                    "e-RAB-ID": 5 + i,
                                    "uL-COUNTvalue": {"pDCP-SN": 1200 + i * 31, "hFN": 42},
                                    "dL-COUNTvalue": {"pDCP-SN": 2400 + i * 47, "hFN": 58},
                                },
                            }
                            for i in range(num_erabs)
                        ],
                    },
                ]
            },
        }
    }


def build_x2ap_ue_ctx_release() -> dict[str, Any]:
    return {
        "initiatingMessage": {
            "procedureCode": 5,  # id-uEContextRelease
            "criticality": "ignore",
            "value": {
                "protocolIEs": [
                    {"id": 10, "criticality": "reject", "value": 1024},
                    {"id": 9, "criticality": "reject", "value": 2048},
                ]
            },
        }
    }


def build_x2ap_rlf_indication(net: dict[str, Any]) -> dict[str, Any]:
    plmn = net["plmns"][0]["bcd_hex"]
    return {
        "initiatingMessage": {
            "procedureCode": 13,  # id-rLFIndication
            "criticality": "ignore",
            "value": {
                "protocolIEs": [
                    {"id": 48, "criticality": "ignore", "value": net["serving_cell"]["pci"]},
                    {
                        "id": 49,
                        "criticality": "ignore",
                        "value": {
                            "pLMN-Identity": plmn,
                            "eUTRANcellIdentifier": net["target_cell"]["cell_id_28b"],
                        },
                    },
                    {"id": 50, "criticality": "ignore", "value": net["serving_cell"]["c_rnti_bits16"]},
                    {"id": 78, "criticality": "ignore", "value": "handoverFailure"},
                ]
            },
        }
    }


def build_x2ap_setup_req(net: dict[str, Any]) -> dict[str, Any]:
    plmn = net["plmns"][0]["bcd_hex"]
    return {
        "initiatingMessage": {
            "procedureCode": 6,  # id-x2Setup
            "criticality": "reject",
            "value": {
                "protocolIEs": [
                    {
                        "id": 21,
                        "criticality": "reject",
                        "value": {
                            "pLMN-Identity": plmn,
                            "eNB-ID": {"macro-eNB-ID": net["serving_cell"]["enb_id_20b"]},
                        },
                    },
                    {
                        "id": 20,
                        "criticality": "reject",
                        "value": [
                            {
                                "servedCellInfo": {
                                    "pCI": net["serving_cell"]["pci"],
                                    "cellId": {
                                        "pLMN-Identity": plmn,
                                        "eUTRANcellIdentifier": net["serving_cell"]["cell_id_28b"],
                                    },
                                    "tAC": net["serving_cell"]["tac_hex"],
                                    "broadcastPLMNs": [p["bcd_hex"] for p in net["plmns"]],
                                    "eUTRA-Mode-Info": {
                                        "tDD": {
                                            "eARFCN": net["serving_cell"]["earfcn_dl"],
                                            "transmission-Bandwidth": "bw100",
                                            "subframeAssignment": "sa2",
                                            "specialSubframe-Info": {
                                                "specialSubframePatterns": "ssp7",
                                                "cyclicPrefixDL": "normal",
                                                "cyclicPrefixUL": "normal",
                                            },
                                        }
                                    },
                                }
                            }
                        ],
                    },
                ]
            },
        }
    }


def build_x2ap_sgnb_add_req(
    net: dict[str, Any],
    menb_to_sgnb_container_hex: str,
) -> dict[str, Any]:
    """X2AP SgNBAdditionRequest for 4G-anchor EN-DC scenario."""
    plmn = net["plmns"][0]["bcd_hex"]
    return {
        "initiatingMessage": {
            "procedureCode": 27,  # id-sgNBAdditionPreparation
            "criticality": "reject",
            "value": {
                "protocolIEs": [
                    {"id": 111, "criticality": "reject", "value": 1024},  # MeNB-UE-X2AP-ID
                    {
                        "id": 248,  # NRUESecurityCapabilities
                        "criticality": "reject",
                        "value": {
                            "nRencryptionAlgorithms": "1110000000000000",
                            "nRintegrityProtectionAlgorithms": "1110000000000000",
                        },
                    },
                    {"id": 203, "criticality": "reject", "value": "11001010" * 32},  # SgNBSecurityKey
                    {
                        "id": 204,
                        "criticality": "reject",
                        "value": {
                            "uEaggregateMaximumBitRateDownlink": 2_000_000_000,
                            "uEaggregateMaximumBitRateUplink": 500_000_000,
                        },
                    },
                    {
                        "id": 205,  # E-RABs-ToBeAdded-SgNBAddReqList
                        "criticality": "reject",
                        "value": [
                            {
                                "id": 209,  # id-E-RABs-ToBeAdded-SgNBAddReq-Item
                                "criticality": "reject",
                                "value": {
                                    "e-RAB-ID": 5,
                                    "drb-ID": 1,
                                    "en-DC-ResourceConfiguration": {
                                        "pDCPatSgNB": "present",
                                        "mCGresources": "present",
                                        "sCGresources": "present",
                                    },
                                    "resource-configuration": {
                                        "sgNBPDCPpresent": {
                                            "full-E-RAB-Level-QoS-Parameters": _x2_qos(9, 6, False),
                                            "s1-UL-GTPtunnelEndpoint": {
                                                "transportLayerAddress": _x2_tla_ipv4(91),
                                                "gTP-TEID": "99887701",
                                            },
                                        }
                                    },
                                },
                            }
                        ],
                    },
                    {"id": 206, "criticality": "reject", "value": menb_to_sgnb_container_hex},
                    {
                        "id": 279,  # MeNBCell-ID
                        "criticality": "reject",
                        "value": {
                            "pLMN-Identity": plmn,
                            "eUTRANcellIdentifier": net["serving_cell"]["cell_id_28b"],
                        },
                    },
                ]
            },
        }
    }


def build_x2ap_sgnb_add_req_ack(sgnb_to_menb_container_hex: str) -> dict[str, Any]:
    """X2AP SgNBAdditionRequestAcknowledge for 4G-anchor EN-DC scenario."""
    return {
        "successfulOutcome": {
            "procedureCode": 27,
            "criticality": "reject",
            "value": {
                "protocolIEs": [
                    {"id": 111, "criticality": "reject", "value": 1024},
                    {"id": 207, "criticality": "reject", "value": 4096},
                    {
                        "id": 210,  # E-RABs-Admitted-ToBeAdded-SgNBAddReqAckList
                        "criticality": "ignore",
                        "value": [
                            {
                                "id": 213,  # id-E-RABs-Admitted-ToBeAdded-SgNBAddReqAck-Item
                                "criticality": "ignore",
                                "value": {
                                    "e-RAB-ID": 5,
                                    "en-DC-ResourceConfiguration": {
                                        "pDCPatSgNB": "present",
                                        "mCGresources": "present",
                                        "sCGresources": "present",
                                    },
                                    "resource-configuration": {
                                        "sgNBPDCPpresent": {
                                            "s1-DL-GTPtunnelEndpoint": {
                                                "transportLayerAddress": _x2_tla_ipv4(92),
                                                "gTP-TEID": "99887702",
                                            }
                                        }
                                    },
                                },
                            }
                        ],
                    },
                    {"id": 211, "criticality": "reject", "value": sgnb_to_menb_container_hex},
                ]
            },
        }
    }
