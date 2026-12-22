"""Complete 3GPP TS 36.331 LTE RRC Uu & InterNode signaling builders.

Covers all major live-network LTE channels & procedures:
  - BCCH-BCH: MIB
  - BCCH-DL-SCH: SIB1, SystemInformation (SIB2 + SIB3 + SIB5)
  - PCCH: Paging (multi-UE S-TMSI)
  - UL-CCCH: RRCConnectionRequest, RRCConnectionReestablishmentRequest
  - DL-CCCH: RRCConnectionSetup (w/ PhysicalConfigDedicated), RRCConnectionReestablishment,
             RRCConnectionReestablishmentReject
  - UL-DCCH: RRCConnectionSetupComplete (Attach/SR/TAU), SecurityModeComplete,
             MeasurementReport (A3 / B1-NR), RRCConnectionReconfigurationComplete,
             RRCConnectionReestablishmentComplete, ULInformationTransfer
  - DL-DCCH: SecurityModeCommand, UECapabilityEnquiry (Rel-16 w/ filters + segAllowed),
             RRCConnectionReconfiguration (InitDRB / CA 3-SCell / HO mobilityControlInfo / VoLTE),
             RRCConnectionRelease (w/ redirect + idleModeMobilityControlInfo), DLInformationTransfer
  - InterNode (EUTRA-InterNodeDefinitions):
             UERadioAccessCapabilityInformation, HandoverPreparationInformation (w/ full UE Cap + AS-Config),
             HandoverCommand (w/ embedded DL-DCCH HO Reconfig)
"""

from __future__ import annotations

from typing import Any


# ---------------------------------------------------------------------------
# Shared realistic LTE RRC Radio / Physical / Measurement building blocks
# ---------------------------------------------------------------------------

def _make_physical_config_dedicated(is_tdd: bool = True, tm4_4tx: bool = True) -> dict[str, Any]:
    """Realistic 96-field sparse `PhysicalConfigDedicated` present in live Setup/Reconfig."""
    cfg: dict[str, Any] = {
        "pdsch-ConfigDedicated": {"p-a": "dB-3"},
        "pucch-ConfigDedicated": {
            "ackNackRepetition": {"release": None},
        },
        "pusch-ConfigDedicated": {
            "betaOffset-ACK-Index": 9,
            "betaOffset-RI-Index": 6,
            "betaOffset-CQI-Index": 6,
        },
        "uplinkPowerControlDedicated": {
            "p0-UE-PUSCH": 0,
            "deltaMCS-Enabled": "en0",
            "accumulationEnabled": True,
            "p0-UE-PUCCH": 0,
            "pSRS-Offset": 7,
            "filterCoefficient": "fc4",
        },
        "cqi-ReportConfig": {
            "cqi-ReportModeAperiodic": "rm30",
            "nomPDSCH-RS-EPRE-Offset": 0,
            "cqi-ReportPeriodic": {
                "setup": {
                    "cqi-PUCCH-ResourceIndex": 12,
                    "cqi-pmi-ConfigIndex": 38,
                    "cqi-FormatIndicatorPeriodic": {"widebandCQI": None},
                    "simultaneousAckNackAndCQI": True,
                }
            },
        },
        "antennaInfo": {
            "explicitValue": {
                "transmissionMode": "tm4" if tm4_4tx else "tm3",
                "codebookSubsetRestriction": (
                    {"n4TxAntenna-tm4": "1" * 64} if tm4_4tx else {"n2TxAntenna-tm3": "11"}
                ),
                "ue-TransmitAntennaSelection": {"release": None},
            }
        },
        "schedulingRequestConfig": {
            "setup": {
                "sr-PUCCH-ResourceIndex": 24,
                "sr-ConfigIndex": 15,
                "dsr-TransMax": "n64",
            }
        },
    }
    if is_tdd:
        cfg["pucch-ConfigDedicated"]["tdd-AckNackFeedbackMode"] = "multiplexing"
    return cfg


def _make_mac_main_config() -> dict[str, Any]:
    return {
        "explicitValue": {
            "ul-SCH-Config": {
                "maxHARQ-Tx": "n5",
                "periodicBSR-Timer": "sf20",
                "retxBSR-Timer": "sf320",
                "ttiBundling": False,
            },
            "drx-Config": {
                "setup": {
                    "onDurationTimer": "psf10",
                    "drx-InactivityTimer": "psf100",
                    "drx-RetransmissionTimer": "psf8",
                    "longDRX-CycleStartOffset": {"sf160": 12},
                }
            },
            "timeAlignmentTimerDedicated": "sf10240",
            "phr-Config": {
                "setup": {
                    "periodicPHR-Timer": "sf200",
                    "prohibitPHR-Timer": "sf100",
                    "dl-PathlossChange": "dB3",
                }
            },
        }
    }


def _make_radio_resource_common_sib(is_tdd: bool = True) -> dict[str, Any]:
    cfg: dict[str, Any] = {
        "rach-ConfigCommon": {
            "preambleInfo": {"numberOfRA-Preambles": "n52"},
            "powerRampingParameters": {
                "powerRampingStep": "dB2",
                "preambleInitialReceivedTargetPower": "dBm-104",
            },
            "ra-SupervisionInfo": {
                "preambleTransMax": "n10",
                "ra-ResponseWindowSize": "sf10",
                "mac-ContentionResolutionTimer": "sf48",
            },
            "maxHARQ-Msg3Tx": 5,
        },
        "bcch-Config": {"modificationPeriodCoeff": "n4"},
        "pcch-Config": {"defaultPagingCycle": "rf128", "nB": "oneT"},
        "prach-Config": {
            "rootSequenceIndex": 128,
            "prach-ConfigInfo": {
                "prach-ConfigIndex": 3,
                "highSpeedFlag": False,
                "zeroCorrelationZoneConfig": 12,
                "prach-FreqOffset": 6,
            },
        },
        "pdsch-ConfigCommon": {"referenceSignalPower": 18, "p-b": 1},
        "pusch-ConfigCommon": {
            "pusch-ConfigBasic": {
                "n-SB": 1,
                "hoppingMode": "interSubFrame",
                "pusch-HoppingOffset": 4,
                "enable64QAM": True,
            },
            "ul-ReferenceSignalsPUSCH": {
                "groupHoppingEnabled": True,
                "groupAssignmentPUSCH": 0,
                "sequenceHoppingEnabled": False,
                "cyclicShift": 0,
            },
        },
        "pucch-ConfigCommon": {
            "deltaPUCCH-Shift": "ds2",
            "nRB-CQI": 2,
            "nCS-AN": 0,
            "n1PUCCH-AN": 36,
        },
        "soundingRS-UL-ConfigCommon": {"release": None},
        "uplinkPowerControlCommon": {
            "p0-NominalPUSCH": -85,
            "alpha": "al08",
            "p0-NominalPUCCH": -108,
            "deltaFList-PUCCH": {
                "deltaF-PUCCH-Format1": "deltaF0",
                "deltaF-PUCCH-Format1b": "deltaF3",
                "deltaF-PUCCH-Format2": "deltaF0",
                "deltaF-PUCCH-Format2a": "deltaF0",
                "deltaF-PUCCH-Format2b": "deltaF0",
            },
            "deltaPreambleMsg3": 4,
        },
        "ul-CyclicPrefixLength": "len1",
    }
    return cfg


def _make_radio_resource_common_ho(is_tdd: bool = False) -> dict[str, Any]:
    cfg: dict[str, Any] = {
        "rach-ConfigCommon": {
            "preambleInfo": {"numberOfRA-Preambles": "n52"},
            "powerRampingParameters": {
                "powerRampingStep": "dB2",
                "preambleInitialReceivedTargetPower": "dBm-104",
            },
            "ra-SupervisionInfo": {
                "preambleTransMax": "n10",
                "ra-ResponseWindowSize": "sf10",
                "mac-ContentionResolutionTimer": "sf48",
            },
            "maxHARQ-Msg3Tx": 5,
        },
        "prach-Config": {
            "rootSequenceIndex": 256,
            "prach-ConfigInfo": {
                "prach-ConfigIndex": 4,
                "highSpeedFlag": False,
                "zeroCorrelationZoneConfig": 12,
                "prach-FreqOffset": 8,
            },
        },
        "pdsch-ConfigCommon": {"referenceSignalPower": 18, "p-b": 1},
        "pusch-ConfigCommon": {
            "pusch-ConfigBasic": {
                "n-SB": 1,
                "hoppingMode": "interSubFrame",
                "pusch-HoppingOffset": 4,
                "enable64QAM": True,
            },
            "ul-ReferenceSignalsPUSCH": {
                "groupHoppingEnabled": True,
                "groupAssignmentPUSCH": 0,
                "sequenceHoppingEnabled": False,
                "cyclicShift": 0,
            },
        },
        "phich-Config": {"phich-Duration": "normal", "phich-Resource": "one"},
        "pucch-ConfigCommon": {
            "deltaPUCCH-Shift": "ds2",
            "nRB-CQI": 2,
            "nCS-AN": 0,
            "n1PUCCH-AN": 36,
        },
        "soundingRS-UL-ConfigCommon": {"release": None},
        "uplinkPowerControlCommon": {
            "p0-NominalPUSCH": -85,
            "alpha": "al08",
            "p0-NominalPUCCH": -108,
            "deltaFList-PUCCH": {
                "deltaF-PUCCH-Format1": "deltaF0",
                "deltaF-PUCCH-Format1b": "deltaF3",
                "deltaF-PUCCH-Format2": "deltaF0",
                "deltaF-PUCCH-Format2a": "deltaF0",
                "deltaF-PUCCH-Format2b": "deltaF0",
            },
            "deltaPreambleMsg3": 4,
        },
        "antennaInfoCommon": {"antennaPortsCount": "an4"},
        "p-Max": 23,
        "ul-CyclicPrefixLength": "len1",
    }
    if is_tdd:
        cfg["tdd-Config"] = {"subframeAssignment": "sa2", "specialSubframePatterns": "ssp7"}
    return cfg


def _make_drb_item(eps_id: int, drb_id: int, is_volte: bool = False) -> dict[str, Any]:
    if is_volte:
        return {
            "eps-BearerIdentity": eps_id,
            "drb-Identity": drb_id,
            "pdcp-Config": {
                "discardTimer": "ms100",
                "rlc-UM": {"pdcp-SN-Size": "len7bits"},
                "headerCompression": {
                    "rohc": {
                        "maxCID": 15,
                        "profiles": {
                            "profile0x0001": True, "profile0x0002": True, "profile0x0003": False,
                            "profile0x0004": True, "profile0x0006": False, "profile0x0101": False,
                            "profile0x0102": False, "profile0x0103": False, "profile0x0104": False,
                        },
                    }
                },
            },
            "rlc-Config": {
                "um-Bi-Directional": {
                    "ul-UM-RLC": {"sn-FieldLength": "size5"},
                    "dl-UM-RLC": {"sn-FieldLength": "size5", "t-Reordering": "ms35"},
                }
            },
            "logicalChannelIdentity": 2 + drb_id,
            "logicalChannelConfig": {
                "ul-SpecificParameters": {
                    "priority": 5,
                    "prioritisedBitRate": "kBps16",
                    "bucketSizeDuration": "ms50",
                    "logicalChannelGroup": 1,
                }
            },
        }
    return {
        "eps-BearerIdentity": eps_id,
        "drb-Identity": drb_id,
        "pdcp-Config": {
            "discardTimer": "infinity",
            "rlc-AM": {"statusReportRequired": True},
            "headerCompression": {"notUsed": None},
        },
        "rlc-Config": {
            "am": {
                "ul-AM-RLC": {
                    "t-PollRetransmit": "ms80",
                    "pollPDU": "p64",
                    "pollByte": "kB125",
                    "maxRetxThreshold": "t16",
                },
                "dl-AM-RLC": {"t-Reordering": "ms40", "t-StatusProhibit": "ms35"},
            }
        },
        "logicalChannelIdentity": 2 + drb_id,
        "logicalChannelConfig": {
            "ul-SpecificParameters": {
                "priority": 10 + (drb_id % 4),
                "prioritisedBitRate": "kBps64",
                "bucketSizeDuration": "ms100",
                "logicalChannelGroup": 3,
            }
        },
    }


def _make_meas_config(net: dict[str, Any], num_objs: int = 4) -> dict[str, Any]:
    earfcns = [net["serving_cell"]["earfcn_dl"]] + net["inter_freq_earfcns"]
    meas_objs = []
    for i in range(num_objs):
        cells = [
            {"cellIndex": j + 1, "physCellId": (100 + i * 40 + j * 9) % 504, "cellIndividualOffset": "dB0"}
            for j in range(6)
        ]
        meas_objs.append(
            {
                "measObjectId": i + 1,
                "measObject": {
                    "measObjectEUTRA": {
                        "carrierFreq": earfcns[i % len(earfcns)],
                        "allowedMeasBandwidth": "mbw100",
                        "presenceAntennaPort1": True,
                        "neighCellConfig": "01",
                        "offsetFreq": "dB0",
                        "cellsToAddModList": cells,
                    }
                },
            }
        )
    rpt_cfgs = [
        {
            "reportConfigId": 1,
            "reportConfig": {
                "reportConfigEUTRA": {
                    "triggerType": {
                        "event": {
                            "eventId": {"eventA3": {"a3-Offset": 6, "reportOnLeave": False}},
                            "hysteresis": 4,
                            "timeToTrigger": "ms320",
                        }
                    },
                    "triggerQuantity": "rsrp",
                    "reportQuantity": "both",
                    "maxReportCells": 8,
                    "reportInterval": "ms480",
                    "reportAmount": "r8",
                }
            },
        },
        {
            "reportConfigId": 2,
            "reportConfig": {
                "reportConfigEUTRA": {
                    "triggerType": {
                        "event": {
                            "eventId": {
                                "eventA2": {"a2-Threshold": {"threshold-RSRP": 35}}
                            },
                            "hysteresis": 4,
                            "timeToTrigger": "ms320",
                        }
                    },
                    "triggerQuantity": "rsrp",
                    "reportQuantity": "both",
                    "maxReportCells": 4,
                    "reportInterval": "ms480",
                    "reportAmount": "r1",
                }
            },
        },
        {
            "reportConfigId": 3,
            "reportConfig": {
                "reportConfigEUTRA": {
                    "triggerType": {
                        "event": {
                            "eventId": {
                                "eventA5": {
                                    "a5-Threshold1": {"threshold-RSRP": 35},
                                    "a5-Threshold2": {"threshold-RSRP": 48},
                                }
                            },
                            "hysteresis": 4,
                            "timeToTrigger": "ms320",
                        }
                    },
                    "triggerQuantity": "rsrp",
                    "reportQuantity": "both",
                    "maxReportCells": 8,
                    "reportInterval": "ms480",
                    "reportAmount": "r4",
                }
            },
        },
        {
            "reportConfigId": 4,
            "reportConfig": {
                "reportConfigEUTRA": {
                    "triggerType": {
                        "event": {
                            "eventId": {"eventA1": {"a1-Threshold": {"threshold-RSRP": 45}}},
                            "hysteresis": 4,
                            "timeToTrigger": "ms320",
                        }
                    },
                    "triggerQuantity": "rsrp",
                    "reportQuantity": "both",
                    "maxReportCells": 4,
                    "reportInterval": "ms480",
                    "reportAmount": "r1",
                }
            },
        },
    ]
    meas_ids = [
        {"measId": i + 1, "measObjectId": (i % num_objs) + 1, "reportConfigId": (i % 4) + 1}
        for i in range(num_objs * 2)
    ]
    return {
        "measObjectToAddModList": meas_objs,
        "reportConfigToAddModList": rpt_cfgs,
        "measIdToAddModList": meas_ids,
        "quantityConfig": {
            "quantityConfigEUTRA": {
                "filterCoefficientRSRP": "fc4",
                "filterCoefficientRSRQ": "fc4",
            }
        },
        "s-Measure": 60,
    }


# ---------------------------------------------------------------------------
# 1. Broadcast & Paging (BCCH-BCH / BCCH-DL-SCH / PCCH)
# ---------------------------------------------------------------------------

def build_lte_mib(net: dict[str, Any]) -> dict[str, Any]:
    return {
        "message": {
            "dl-Bandwidth": net["serving_cell"]["bandwidth"],
            "phich-Config": {"phich-Duration": "normal", "phich-Resource": "one"},
            "systemFrameNumber": "00101010",
            "schedulingInfoSIB1-BR-r13": 0,
            "systemInfoUnchanged-BR-r15": False,
            "partEARFCN-17": {"spare": "00"},
            "spare": "0",
        }
    }


def build_lte_sib1(net: dict[str, Any]) -> dict[str, Any]:
    plmn_list = [
        {
            "plmn-Identity": {"mcc": p["mcc"], "mnc": p["mnc"]},
            "cellReservedForOperatorUse": "notReserved",
        }
        for p in net["plmns"]
    ]
    return {
        "message": {
            "c1": {
                "systemInformationBlockType1": {
                    "cellAccessRelatedInfo": {
                        "plmn-IdentityList": plmn_list,
                        "trackingAreaCode": net["serving_cell"]["tac_bits16"],
                        "cellIdentity": net["serving_cell"]["cell_id_28b"],
                        "cellBarred": "notBarred",
                        "intraFreqReselection": "allowed",
                        "csg-Indication": False,
                    },
                    "cellSelectionInfo": {"q-RxLevMin": -64, "q-RxLevMinOffset": 2},
                    "p-Max": 23,
                    "freqBandIndicator": net["serving_cell"]["band"],
                    "schedulingInfoList": [
                        {"si-Periodicity": "rf16", "sib-MappingInfo": []},
                        {"si-Periodicity": "rf32", "sib-MappingInfo": ["sibType3", "sibType4"]},
                        {"si-Periodicity": "rf64", "sib-MappingInfo": ["sibType5"]},
                    ],
                    "tdd-Config": {
                        "subframeAssignment": net["serving_cell"]["tdd_subframe_assignment"],
                        "specialSubframePatterns": net["serving_cell"]["tdd_special_subframe"],
                    },
                    "si-WindowLength": "ms20",
                    "systemInfoValueTag": 15,
                    "nonCriticalExtension": {
                        "nonCriticalExtension": {
                            "ims-EmergencySupport-r9": "true",
                            "cellSelectionInfo-v920": {"q-QualMin-r9": -20, "q-QualMinOffset-r9": 1},
                        }
                    },
                }
            }
        }
    }


def build_lte_si_sib2_3_5(net: dict[str, Any]) -> dict[str, Any]:
    """SystemInformation carrying SIB2 + SIB3 + SIB5 (typical urban multi-layer LTE cell)."""
    inter_freqs = [
        {
            "dl-CarrierFreq": earfcn,
            "q-RxLevMin": -64,
            "p-Max": 23,
            "t-ReselectionEUTRA": 1,
            "threshX-High": 8,
            "threshX-Low": 6,
            "allowedMeasBandwidth": "mbw100",
            "presenceAntennaPort1": True,
            "cellReselectionPriority": 5 - (i % 4),
            "neighCellConfig": "01",
            "q-OffsetFreq": "dB0",
        }
        for i, earfcn in enumerate(net["inter_freq_earfcns"])
    ]
    return {
        "message": {
            "c1": {
                "systemInformation": {
                    "criticalExtensions": {
                        "systemInformation-r8": {
                            "sib-TypeAndInfo": [
                                {
                                    "sib2": {
                                        "radioResourceConfigCommon": _make_radio_resource_common_sib(True),
                                        "ue-TimersAndConstants": {
                                            "t300": "ms1000",
                                            "t301": "ms1000",
                                            "t310": "ms1000",
                                            "n310": "n10",
                                            "t311": "ms10000",
                                            "n311": "n1",
                                        },
                                        "freqInfo": {
                                            "ul-Bandwidth": net["serving_cell"]["bandwidth"],
                                            "additionalSpectrumEmission": 1,
                                        },
                                        "timeAlignmentTimerCommon": "infinity",
                                    }
                                },
                                {
                                    "sib3": {
                                        "cellReselectionInfoCommon": {"q-Hyst": "dB4"},
                                        "cellReselectionServingFreqInfo": {
                                            "s-NonIntraSearch": 8,
                                            "threshServingLow": 4,
                                            "cellReselectionPriority": 6,
                                        },
                                        "intraFreqCellReselectionInfo": {
                                            "q-RxLevMin": -64,
                                            "p-Max": 23,
                                            "s-IntraSearch": 29,
                                            "allowedMeasBandwidth": "mbw100",
                                            "presenceAntennaPort1": True,
                                            "neighCellConfig": "01",
                                            "t-ReselectionEUTRA": 1,
                                        },
                                    }
                                },
                                {
                                    "sib5": {
                                        "interFreqCarrierFreqList": inter_freqs,
                                    }
                                },
                            ]
                        }
                    }
                }
            }
        }
    }


def build_lte_pcch_paging(net: dict[str, Any], num_records: int = 6) -> dict[str, Any]:
    recs = [
        {
            "ue-Identity": {
                "s-TMSI": {
                    "mmec": net["mme"]["mmec_bits8"],
                    "m-TMSI": f"{0xCAFE0000 + i * 0x1111:032b}",
                }
            },
            "cn-Domain": "ps",
        }
        for i in range(num_records)
    ]
    return {"message": {"c1": {"paging": {"pagingRecordList": recs}}}}


# ---------------------------------------------------------------------------
# 2. Access, Security, NAS Transfer & Capability Enquiry
# ---------------------------------------------------------------------------

def build_lte_rrc_conn_req(net: dict[str, Any], cause: str = "mo-Data") -> dict[str, Any]:
    return {
        "message": {
            "c1": {
                "rrcConnectionRequest": {
                    "criticalExtensions": {
                        "rrcConnectionRequest-r8": {
                            "ue-Identity": {
                                "s-TMSI": {
                                    "mmec": net["mme"]["mmec_bits8"],
                                    "m-TMSI": net["mme"]["m_tmsi_bits32"],
                                }
                            },
                            "establishmentCause": cause,
                            "spare": "0",
                        }
                    }
                }
            }
        }
    }


def build_lte_rrc_conn_setup(net: dict[str, Any]) -> dict[str, Any]:
    """RRCConnectionSetup with SRB1 + MAC-MainConfig + PhysicalConfigDedicated."""
    return {
        "message": {
            "c1": {
                "rrcConnectionSetup": {
                    "rrc-TransactionIdentifier": 0,
                    "criticalExtensions": {
                        "c1": {
                            "rrcConnectionSetup-r8": {
                                "radioResourceConfigDedicated": {
                                    "srb-ToAddModList": [
                                        {
                                            "srb-Identity": 1,
                                            "rlc-Config": {
                                                "explicitValue": {
                                                    "am": {
                                                        "ul-AM-RLC": {
                                                            "t-PollRetransmit": "ms45",
                                                            "pollPDU": "pInfinity",
                                                            "pollByte": "kBinfinity",
                                                            "maxRetxThreshold": "t8",
                                                        },
                                                        "dl-AM-RLC": {
                                                            "t-Reordering": "ms35",
                                                            "t-StatusProhibit": "ms0",
                                                        },
                                                    }
                                                }
                                            },
                                            "logicalChannelConfig": {"defaultValue": None},
                                        }
                                    ],
                                    "mac-MainConfig": _make_mac_main_config(),
                                    "physicalConfigDedicated": _make_physical_config_dedicated(True, True),
                                }
                            }
                        }
                    },
                }
            }
        }
    }


def build_lte_rrc_conn_setup_comp(net: dict[str, Any], kind: str = "sr") -> dict[str, Any]:
    """RRCConnectionSetupComplete carrying realistic Attach / ServiceRequest / TAU NAS PDU."""
    if kind == "attach":
        nas_hex = (
            "07417108091010103254769802E0E000200203D011271A8080211001000010"
            "810600000000830600000000000D00000A005264F0001A2B5C0A003103E5E034"
        )
    elif kind == "tau":
        nas_hex = (
            "0748010BF664F00080013ACAFEBA5264F0001A2B5804E0E0C0403103E5E03457022000"
        )
    else:  # TS 24.301 §8.2.25 Service Request (0xC7=ServiceRequest+EMM, KSI+Seq=0x5F, shortMAC=0x1A2B)
        nas_hex = "C75F1A2B"
    return {
        "message": {
            "c1": {
                "rrcConnectionSetupComplete": {
                    "rrc-TransactionIdentifier": 0,
                    "criticalExtensions": {
                        "c1": {
                            "rrcConnectionSetupComplete-r8": {
                                "selectedPLMN-Identity": 1,
                                "registeredMME": {
                                    "plmn-Identity": {
                                        "mcc": net["plmns"][0]["mcc"],
                                        "mnc": net["plmns"][0]["mnc"],
                                    },
                                    "mmegi": net["mme"]["mmegi_bits16"],
                                    "mmec": net["mme"]["mmec_bits8"],
                                },
                                "dedicatedInfoNAS": nas_hex,
                            }
                        }
                    },
                }
            }
        }
    }


def build_lte_sec_mode_cmd() -> dict[str, Any]:
    return {
        "message": {
            "c1": {
                "securityModeCommand": {
                    "rrc-TransactionIdentifier": 0,
                    "criticalExtensions": {
                        "c1": {
                            "securityModeCommand-r8": {
                                "securityConfigSMC": {
                                    "securityAlgorithmConfig": {
                                        "cipheringAlgorithm": "eea2",
                                        "integrityProtAlgorithm": "eia2",
                                    }
                                }
                            }
                        }
                    },
                }
            }
        }
    }


def build_lte_sec_mode_comp() -> dict[str, Any]:
    return {
        "message": {
            "c1": {
                "securityModeComplete": {
                    "rrc-TransactionIdentifier": 0,
                    "criticalExtensions": {"securityModeComplete-r8": {}},
                }
            }
        }
    }


def build_lte_ue_cap_enquiry(include_endc: bool = True) -> dict[str, Any]:
    """Rel-16 UECapabilityEnquiry with frequency band filter, reducedFormat, EN-DC & segmentation."""
    req_rats = ["eutra", "eutra-nr", "nr"] if include_endc else ["eutra"]
    return {
        "message": {
            "c1": {
                "ueCapabilityEnquiry": {
                    "rrc-TransactionIdentifier": 1,
                    "criticalExtensions": {
                        "c1": {
                            "ueCapabilityEnquiry-r8": {
                                "ue-CapabilityRequest": req_rats,
                                "nonCriticalExtension": {
                                    "nonCriticalExtension": {
                                        "requestedFrequencyBands-r11": [1, 3, 5, 8, 34, 38, 39, 40, 41],
                                        "nonCriticalExtension": {
                                            "requestReducedFormat-r13": "true",
                                            "requestSkipFallbackComb-r13": "true",
                                            "requestedMaxCCsDL-r13": 5,
                                            "requestedMaxCCsUL-r13": 2,
                                            "nonCriticalExtension": {
                                                "nonCriticalExtension": {
                                                    "nonCriticalExtension": {
                                                        "nonCriticalExtension": {
                                                            "nonCriticalExtension": {
                                                                "nonCriticalExtension": {
                                                                    "rrc-SegAllowed-r16": "enabled"
                                                                }
                                                            }
                                                        }
                                                    }
                                                }
                                            },
                                        },
                                    }
                                },
                            }
                        }
                    },
                }
            }
        }
    }


def build_lte_ul_info_transfer() -> dict[str, Any]:
    # Ciphered EPS NAS Auth Response / ESM Activate Default Bearer Accept (36B)
    nas = (bytes([0x27, 0x3A, 0x7C, 0x91, 0x05, 0x02]) + bytes([(0x21 + i * 13) & 0xFF for i in range(30)])).hex().upper()
    return {
        "message": {
            "c1": {
                "ulInformationTransfer": {
                    "criticalExtensions": {
                        "c1": {
                            "ulInformationTransfer-r8": {
                                "dedicatedInfoType": {"dedicatedInfoNAS": nas}
                            }
                        }
                    }
                }
            }
        }
    }


def build_lte_dl_info_transfer() -> dict[str, Any]:
    # EPS NAS Authentication Request / TAU Accept (54B)
    nas = (bytes([0x27, 0xA1, 0xB2, 0xC3, 0xD4, 0x04]) + bytes([(0x55 + i * 7) & 0xFF for i in range(48)])).hex().upper()
    return {
        "message": {
            "c1": {
                "dlInformationTransfer": {
                    "rrc-TransactionIdentifier": 0,
                    "criticalExtensions": {
                        "c1": {
                            "dlInformationTransfer-r8": {
                                "dedicatedInfoType": {"dedicatedInfoNAS": nas}
                            }
                        }
                    },
                }
            }
        }
    }


# ---------------------------------------------------------------------------
# 3. Reconfiguration (Init DRB / CA SCells / HO Command / VoLTE) & Complete
# ---------------------------------------------------------------------------

def build_lte_reconfig_init_drb(net: dict[str, Any]) -> dict[str, Any]:
    """Initial DRB + SRB2 + MeasConfig + PhysicalConfigDedicated + NAS Reconfiguration."""
    drbs = [_make_drb_item(5, 1, False), _make_drb_item(6, 2, False)]
    nas_list = [
        (bytes([0x27, 0x11, 0x22, 0x33, 0x44, 0x01]) + bytes([(0x40 + k * 11) & 0xFF for k in range(38)])).hex().upper()
    ]
    return {
        "message": {
            "c1": {
                "rrcConnectionReconfiguration": {
                    "rrc-TransactionIdentifier": 1,
                    "criticalExtensions": {
                        "c1": {
                            "rrcConnectionReconfiguration-r8": {
                                "measConfig": _make_meas_config(net, 4),
                                "dedicatedInfoNASList": nas_list,
                                "radioResourceConfigDedicated": {
                                    "srb-ToAddModList": [
                                        {
                                            "srb-Identity": 2,
                                            "rlc-Config": {"defaultValue": None},
                                            "logicalChannelConfig": {"defaultValue": None},
                                        }
                                    ],
                                    "drb-ToAddModList": drbs,
                                    "mac-MainConfig": _make_mac_main_config(),
                                    "physicalConfigDedicated": _make_physical_config_dedicated(True, True),
                                },
                            }
                        }
                    },
                }
            }
        }
    }


def build_lte_reconfig_ca_scell(net: dict[str, Any]) -> dict[str, Any]:
    """4CC Carrier Aggregation SCell Addition (3 SCells in v1020 + MeasConfig)."""
    scells = []
    for sc in net["ca_scells"]:
        scells.append(
            {
                "sCellIndex-r10": sc["scell_idx"],
                "cellIdentification-r10": {
                    "physCellId-r10": sc["pci"],
                    "dl-CarrierFreq-r10": sc["earfcn_dl"],
                },
                "radioResourceConfigCommonSCell-r10": {
                    "nonUL-Configuration-r10": {
                        "dl-Bandwidth-r10": sc["bw"],
                        "antennaInfoCommon-r10": {"antennaPortsCount": "an4"},
                        "phich-Config-r10": {"phich-Duration": "normal", "phich-Resource": "one"},
                        "pdsch-ConfigCommon-r10": {"referenceSignalPower": 18, "p-b": 1},
                    }
                },
                "radioResourceConfigDedicatedSCell-r10": {
                    "physicalConfigDedicatedSCell-r10": {
                        "nonUL-Configuration-r10": {
                            "antennaInfo-r10": {
                                "transmissionMode-r10": "tm4",
                                "codebookSubsetRestriction-r10": "1" * 64,
                                "ue-TransmitAntennaSelection": {"release": None},
                            },
                            "pdsch-ConfigDedicated-r10": {"p-a": "dB-3"},
                        }
                    }
                },
            }
        )
    return {
        "message": {
            "c1": {
                "rrcConnectionReconfiguration": {
                    "rrc-TransactionIdentifier": 2,
                    "criticalExtensions": {
                        "c1": {
                            "rrcConnectionReconfiguration-r8": {
                                "measConfig": _make_meas_config(net, 4),
                                "radioResourceConfigDedicated": {
                                    "physicalConfigDedicated": _make_physical_config_dedicated(True, True),
                                },
                                "nonCriticalExtension": {
                                    "nonCriticalExtension": {
                                        "nonCriticalExtension": {
                                            "sCellToAddModList-r10": scells,
                                        }
                                    }
                                },
                            }
                        }
                    },
                }
            }
        }
    }


def build_lte_reconfig_ho_cmd(net: dict[str, Any]) -> dict[str, Any]:
    """Handover RRCConnectionReconfiguration carrying mobilityControlInfo + securityConfigHO."""
    tgt = net["target_cell"]
    return {
        "message": {
            "c1": {
                "rrcConnectionReconfiguration": {
                    "rrc-TransactionIdentifier": 3,
                    "criticalExtensions": {
                        "c1": {
                            "rrcConnectionReconfiguration-r8": {
                                "measConfig": _make_meas_config(net, 3),
                                "mobilityControlInfo": {
                                    "targetPhysCellId": tgt["pci"],
                                    "carrierFreq": {
                                        "dl-CarrierFreq": tgt["earfcn_dl"],
                                        "ul-CarrierFreq": tgt["earfcn_ul"],
                                    },
                                    "carrierBandwidth": {
                                        "dl-Bandwidth": tgt["bandwidth"],
                                        "ul-Bandwidth": tgt["bandwidth"],
                                    },
                                    "additionalSpectrumEmission": 1,
                                    "t304": "ms1000",
                                    "newUE-Identity": tgt["new_c_rnti_bits16"],
                                    "radioResourceConfigCommon": _make_radio_resource_common_ho(False),
                                    "rach-ConfigDedicated": {
                                        "ra-PreambleIndex": 55,
                                        "ra-PRACH-MaskIndex": 0,
                                    },
                                },
                                "radioResourceConfigDedicated": {
                                    "srb-ToAddModList": [
                                        {"srb-Identity": 1, "rlc-Config": {"defaultValue": None}, "logicalChannelConfig": {"defaultValue": None}},
                                        {"srb-Identity": 2, "rlc-Config": {"defaultValue": None}, "logicalChannelConfig": {"defaultValue": None}},
                                    ],
                                    "drb-ToAddModList": [_make_drb_item(5, 1, False), _make_drb_item(6, 2, True)],
                                    "mac-MainConfig": _make_mac_main_config(),
                                    "physicalConfigDedicated": _make_physical_config_dedicated(False, True),
                                },
                                "securityConfigHO": {
                                    "handoverType": {
                                        "intraLTE": {
                                            "securityAlgorithmConfig": {
                                                "cipheringAlgorithm": "eea2",
                                                "integrityProtAlgorithm": "eia2",
                                            },
                                            "keyChangeIndicator": False,
                                            "nextHopChainingCount": 2,
                                        }
                                    }
                                },
                            }
                        }
                    },
                }
            }
        }
    }


def build_lte_reconfig_volte_drb(net: dict[str, Any]) -> dict[str, Any]:
    """VoLTE Dedicated QCI1 GBR Bearer Activation Reconfiguration (UM RLC + RoHC)."""
    nas_list = [
        (bytes([0x27, 0x88, 0x99, 0xAA, 0xBB, 0x05]) + bytes([(0x13 + k * 9) & 0xFF for k in range(36)])).hex().upper()
    ]
    return {
        "message": {
            "c1": {
                "rrcConnectionReconfiguration": {
                    "rrc-TransactionIdentifier": 1,
                    "criticalExtensions": {
                        "c1": {
                            "rrcConnectionReconfiguration-r8": {
                                "dedicatedInfoNASList": nas_list,
                                "radioResourceConfigDedicated": {
                                    "drb-ToAddModList": [_make_drb_item(7, 3, True)],
                                },
                            }
                        }
                    },
                }
            }
        }
    }


def build_lte_reconfig_comp() -> dict[str, Any]:
    return {
        "message": {
            "c1": {
                "rrcConnectionReconfigurationComplete": {
                    "rrc-TransactionIdentifier": 1,
                    "criticalExtensions": {"rrcConnectionReconfigurationComplete-r8": {}},
                }
            }
        }
    }


# ---------------------------------------------------------------------------
# 4. MeasurementReport (A3 & EN-DC B1-NR) & RRCConnectionRelease
# ---------------------------------------------------------------------------

def build_lte_meas_rpt_a3(net: dict[str, Any]) -> dict[str, Any]:
    neighs = []
    for i in range(8):
        item: dict[str, Any] = {
            "physCellId": (108 + (i + 1) * 29) % 504,
            "measResult": {
                "rsrpResult": 68 - i * 3,
                "rsrqResult": 28 - i,
            },
        }
        if i == 0:
            item["cgi-Info"] = {
                "cellGlobalId": {
                    "plmn-Identity": {"mcc": net["plmns"][0]["mcc"], "mnc": net["plmns"][0]["mnc"]},
                    "cellIdentity": net["target_cell"]["cell_id_28b"],
                },
                "trackingAreaCode": net["target_cell"]["tac_bits16"],
            }
        neighs.append(item)
    return {
        "message": {
            "c1": {
                "measurementReport": {
                    "criticalExtensions": {
                        "c1": {
                            "measurementReport-r8": {
                                "measResults": {
                                    "measId": 1,
                                    "measResultPCell": {"rsrpResult": 54, "rsrqResult": 22},
                                    "measResultNeighCells": {"measResultListEUTRA": neighs},
                                }
                            }
                        }
                    }
                }
            }
        }
    }


def build_lte_meas_rpt_b1_nr(net: dict[str, Any]) -> dict[str, Any]:
    """EN-DC B1-NR MeasurementReport (`measResultNeighCells -> measResultListNR-r15`)."""
    return {
        "message": {
            "c1": {
                "measurementReport": {
                    "criticalExtensions": {
                        "c1": {
                            "measurementReport-r8": {
                                "measResults": {
                                    "measId": 5,
                                    "measResultPCell": {"rsrpResult": 60, "rsrqResult": 24},
                                    "measResultNeighCells": {
                                        "measResultNeighCellListNR-r15": [
                                            {
                                                "pci-r15": 300 + i * 17,
                                                "measResultCell-r15": {
                                                    "rsrpResult-r15": 82 - i * 4,
                                                    "rsrqResult-r15": 64 - i * 2,
                                                    "rs-sinr-Result-r15": 78 - i * 3,
                                                },
                                            }
                                            for i in range(4)
                                        ]
                                    },
                                }
                            }
                        }
                    }
                }
            }
        }
    }


def build_lte_rrc_release(net: dict[str, Any]) -> dict[str, Any]:
    return {
        "message": {
            "c1": {
                "rrcConnectionRelease": {
                    "rrc-TransactionIdentifier": 0,
                    "criticalExtensions": {
                        "c1": {
                            "rrcConnectionRelease-r8": {
                                "releaseCause": "other",
                                "redirectedCarrierInfo": {"eutra": net["inter_freq_earfcns"][0]},
                                "idleModeMobilityControlInfo": {
                                    "freqPriorityListEUTRA": [
                                        {"carrierFreq": earfcn, "cellReselectionPriority": 7 - i}
                                        for i, earfcn in enumerate(net["inter_freq_earfcns"][:4])
                                    ],
                                    "t320": "min30",
                                },
                            }
                        }
                    },
                }
            }
        }
    }


# ---------------------------------------------------------------------------
# 5. RRC Connection Reestablishment (Request / Reestablishment / Complete / Reject)
# ---------------------------------------------------------------------------

def build_lte_reest_req(net: dict[str, Any]) -> dict[str, Any]:
    return {
        "message": {
            "c1": {
                "rrcConnectionReestablishmentRequest": {
                    "criticalExtensions": {
                        "rrcConnectionReestablishmentRequest-r8": {
                            "ue-Identity": {
                                "c-RNTI": net["serving_cell"]["c_rnti_bits16"],
                                "physCellId": net["serving_cell"]["pci"],
                                "shortMAC-I": "1010010111000011",
                            },
                            "reestablishmentCause": "handoverFailure",
                            "spare": "00",
                        }
                    }
                }
            }
        }
    }


def build_lte_reest() -> dict[str, Any]:
    return {
        "message": {
            "c1": {
                "rrcConnectionReestablishment": {
                    "rrc-TransactionIdentifier": 0,
                    "criticalExtensions": {
                        "c1": {
                            "rrcConnectionReestablishment-r8": {
                                "radioResourceConfigDedicated": {
                                    "srb-ToAddModList": [
                                        {
                                            "srb-Identity": 1,
                                            "rlc-Config": {"defaultValue": None},
                                            "logicalChannelConfig": {"defaultValue": None},
                                        }
                                    ],
                                    "mac-MainConfig": _make_mac_main_config(),
                                    "physicalConfigDedicated": _make_physical_config_dedicated(True, False),
                                },
                                "nextHopChainingCount": 1,
                            }
                        }
                    },
                }
            }
        }
    }


def build_lte_reest_comp() -> dict[str, Any]:
    return {
        "message": {
            "c1": {
                "rrcConnectionReestablishmentComplete": {
                    "rrc-TransactionIdentifier": 0,
                    "criticalExtensions": {"rrcConnectionReestablishmentComplete-r8": {}},
                }
            }
        }
    }


def build_lte_reest_rej() -> dict[str, Any]:
    return {
        "message": {
            "c1": {
                "rrcConnectionReestablishmentReject": {
                    "criticalExtensions": {"rrcConnectionReestablishmentReject-r8": {}}
                }
            }
        }
    }


# ---------------------------------------------------------------------------
# 6. InterNode Containers (`EUTRA-InterNodeDefinitions`, TS 36.331 §10.2.2)
# ---------------------------------------------------------------------------

def build_ue_radio_access_cap_info(ue_cap_info_ul_dcch_hex: str) -> dict[str, Any]:
    """`UERadioAccessCapabilityInformation` carried inside S1AP `UERadioCapability` IE (id=74)."""
    return {
        "criticalExtensions": {
            "c1": {
                "ueRadioAccessCapabilityInformation-r8": {
                    "ue-RadioAccessCapabilityInfo": ue_cap_info_ul_dcch_hex
                }
            }
        }
    }


def build_handover_prep_info(
    net: dict[str, Any],
    eutra_cap_hex: str,
    mrdc_cap_hex: str | None = None,
    nr_cap_hex: str | None = None,
) -> dict[str, Any]:
    """`HandoverPreparationInformation` carried inside X2AP `rRC-Context` and S1AP `rRC-Container`."""
    containers: list[dict[str, Any]] = [
        {"rat-Type": "eutra", "ueCapabilityRAT-Container": eutra_cap_hex}
    ]
    if mrdc_cap_hex:
        containers.append({"rat-Type": "eutra-nr", "ueCapabilityRAT-Container": mrdc_cap_hex})
    if nr_cap_hex:
        containers.append({"rat-Type": "nr", "ueCapabilityRAT-Container": nr_cap_hex})

    sib1_r8_only = build_lte_sib1(net)["message"]["c1"]["systemInformationBlockType1"].copy()
    sib1_r8_only.pop("nonCriticalExtension", None)
    sib2 = build_lte_si_sib2_3_5(net)["message"]["c1"]["systemInformation"]["criticalExtensions"][
        "systemInformation-r8"
    ]["sib-TypeAndInfo"][0]["sib2"]

    return {
        "criticalExtensions": {
            "c1": {
                "handoverPreparationInformation-r8": {
                    "ue-RadioAccessCapabilityInfo": containers,
                    "as-Config": {
                        "sourceMeasConfig": _make_meas_config(net, 3),
                        "sourceRadioResourceConfig": {
                            "srb-ToAddModList": [
                                {"srb-Identity": 1, "rlc-Config": {"defaultValue": None}, "logicalChannelConfig": {"defaultValue": None}},
                                {"srb-Identity": 2, "rlc-Config": {"defaultValue": None}, "logicalChannelConfig": {"defaultValue": None}},
                            ],
                            "drb-ToAddModList": [_make_drb_item(5, 1, False), _make_drb_item(6, 2, True)],
                            "mac-MainConfig": _make_mac_main_config(),
                            "physicalConfigDedicated": _make_physical_config_dedicated(True, True),
                        },
                        "sourceSecurityAlgorithmConfig": {
                            "cipheringAlgorithm": "eea2",
                            "integrityProtAlgorithm": "eia2",
                        },
                        "sourceUE-Identity": net["serving_cell"]["c_rnti_bits16"],
                        "sourceMasterInformationBlock": build_lte_mib(net)["message"],
                        "sourceSystemInformationBlockType1": sib1_r8_only,
                        "sourceSystemInformationBlockType2": sib2,
                        "antennaInfoCommon": {"antennaPortsCount": "an4"},
                        "sourceDl-CarrierFreq": net["serving_cell"]["earfcn_dl"],
                    },
                    "rrm-Config": {"ue-InactiveTime": "s10"},
                }
            }
        }
    }


def build_handover_command(ho_reconfig_dl_dcch_hex: str) -> dict[str, Any]:
    """`HandoverCommand` carried inside X2AP/S1AP Target->Source transparent containers."""
    return {
        "criticalExtensions": {
            "c1": {
                "handoverCommand-r8": {
                    "handoverCommandMessage": ho_reconfig_dl_dcch_hex
                }
            }
        }
    }
