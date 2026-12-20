#!/usr/bin/env python3
"""Generate and TShark-verify a realistic 3GPP S1AP / LTE-RRC / NR-RRC benchmark corpus.

Every entry is:
  1. Built from a realistic 3GPP TS 36.413 / TS 36.331 / TS 38.331 VASN-JSON structure
     (or preserved golden hex vector),
  2. Encoded into APER / UPER bytes via `vasn-tracer-cli encode`,
  3. Verified bit-for-bit via `vasn-tracer-cli roundtrip`,
  4. Independently dissected by Wireshark `tshark 4.2.2` with ZERO malformed / expert errors.

Outputs:
  - `benches/corpus/corpus_3gpp.json`  (machine-readable corpus metadata & hex vectors)
  - `benches/corpus_data.rs`           (Rust byte-array constants included by `bench_driver.rs`)
"""

from __future__ import annotations

import json
import os
import subprocess
import sys
import tempfile
from dataclasses import dataclass
from pathlib import Path
from typing import Any

SCRIPT_DIR = Path(__file__).resolve().parent
BENCHES_DIR = SCRIPT_DIR.parent
REPO_ROOT = BENCHES_DIR.parent
TRACER_CLI = REPO_ROOT / "target" / "release" / "vasn-tracer-cli"

sys.path.insert(0, str(REPO_ROOT / "tests" / "tshark_harness"))
import verify_tshark  # noqa: E402


@dataclass
class CorpusSpec:
    const_name: str
    key: str
    protocol: str  # "s1ap" | "lte-rrc" | "nr-rrc"
    rule: str      # "aper" | "uper"
    root_type: str
    dissector: str
    description: str
    value: dict[str, Any] | None = None
    fixed_hex: str | None = None


def _encode_via_tracer(protocol: str, rule: str, root_type: str, obj: dict[str, Any]) -> str:
    schema_dir = REPO_ROOT / ".specs" / "3gpp" / protocol
    with tempfile.NamedTemporaryFile("w", suffix=".json", delete=False) as tf:
        json.dump(obj, tf)
        in_path = tf.name
    try:
        proc = subprocess.run(
            [
                str(TRACER_CLI),
                "encode",
                "--rule",
                rule,
                "--schema",
                str(schema_dir),
                "--type",
                root_type,
                "--input",
                in_path,
            ],
            capture_output=True,
            text=True,
            check=False,
        )
        if proc.returncode != 0:
            raise RuntimeError(
                f"vasn-tracer-cli encode failed for {protocol}/{root_type}:\n"
                f"STDOUT: {proc.stdout}\nSTDERR: {proc.stderr}"
            )
        return proc.stdout.strip().upper()
    finally:
        os.unlink(in_path)


def _roundtrip_via_tracer(protocol: str, rule: str, root_type: str, hex_str: str) -> None:
    schema_dir = REPO_ROOT / ".specs" / "3gpp" / protocol
    proc = subprocess.run(
        [
            str(TRACER_CLI),
            "roundtrip",
            "--rule",
            rule,
            "--schema",
            str(schema_dir),
            "--type",
            root_type,
            "--hex",
            hex_str,
        ],
        capture_output=True,
        text=True,
        check=False,
    )
    if proc.returncode != 0:
        raise RuntimeError(
            f"vasn-tracer-cli roundtrip failed for {protocol}/{root_type}:\n"
            f"STDOUT: {proc.stdout}\nSTDERR: {proc.stderr}"
        )


def _verify_with_tshark(hex_str: str, dissector: str, label: str) -> int:
    raw = bytes.fromhex(hex_str)
    res = verify_tshark.dissect_with_tshark(raw, dissector)
    if not res["ok"] or res["errors"]:
        raise RuntimeError(
            f"tshark dissection failed for {label} ({dissector}, {len(raw)}B):\n"
            f"errors={json.dumps(res['errors'][:10], indent=2)}"
        )
    return len(res["fields"])


# ---------------------------------------------------------------------------
# 1. Realistic S1AP (3GPP TS 36.413, APER) payloads
# ---------------------------------------------------------------------------

def build_s1ap_init_ue() -> dict[str, Any]:
    """~110B InitialUEMessage: eNB-UE-S1AP-ID, 48B Attach/Service NAS-PDU, TAI, CGI, Cause, S-TMSI, GUMMEI."""
    # Realistic 48-byte EMM Attach Request / NAS-PDU octet payload (opaque OCTET STRING in S1AP).
    nas_hex = (
        "07417108091010103254769802E0E000200203D011271A8080211001000010"
        "810600000000830600000000000D00000A00"
    )
    return {
        "initiatingMessage": {
            "procedureCode": 12,  # id-initialUEMessage
            "criticality": "ignore",
            "value": {
                "protocolIEs": [
                    {"id": 8, "criticality": "reject", "value": 104857},  # eNB-UE-S1AP-ID
                    {"id": 26, "criticality": "reject", "value": nas_hex},  # NAS-PDU (48B)
                    {
                        "id": 67,  # TAI
                        "criticality": "reject",
                        "value": {"pLMNidentity": "64F000", "tAC": "1A2B"},
                    },
                    {
                        "id": 100,  # EUTRAN-CGI
                        "criticality": "ignore",
                        "value": {
                            "pLMNidentity": "64F000",
                            "cell-ID": "0001001000110100010101100111",  # 28 bits
                        },
                    },
                    {"id": 134, "criticality": "ignore", "value": "mo-Signalling"},
                    {
                        "id": 96,  # S-TMSI
                        "criticality": "reject",
                        "value": {"mMEC": "3A", "m-TMSI": "CAFEBABE"},
                    },
                    {
                        "id": 75,  # GUMMEI
                        "criticality": "reject",
                        "value": {
                            "pLMN-Identity": "64F000",
                            "mME-Group-ID": "8001",
                            "mME-Code": "3A",
                        },
                    },
                ]
            },
        }
    }


def build_s1ap_init_ctx_setup() -> dict[str, Any]:
    """~560B InitialContextSetupRequest: 6 E-RABs w/ QoS+GBR+IPv4/IPv6+NAS, SecurityKey, UERadioCap."""
    erab_items = []
    for idx in range(6):
        is_gbr = idx < 2
        qos: dict[str, Any] = {
            "qCI": 1 if idx == 0 else (5 if idx == 1 else 9),
            "allocationRetentionPriority": {
                "priorityLevel": 2 + idx,
                "pre-emptionCapability": "shall-not-trigger-pre-emption" if idx % 2 == 0 else "may-trigger-pre-emption",
                "pre-emptionVulnerability": "not-pre-emptable" if idx < 2 else "pre-emptable",
            },
        }
        if is_gbr:
            qos["gbrQosInformation"] = {
                "e-RAB-MaximumBitrateDL": 50_000_000 + idx * 10_000_000,
                "e-RAB-MaximumBitrateUL": 20_000_000 + idx * 5_000_000,
                "e-RAB-GuaranteedBitrateDL": 10_000_000,
                "e-RAB-GuaranteedBitrateUL": 5_000_000,
            }
        # Alternate 32-bit IPv4 and 128-bit IPv6 transport layer addresses
        tla_bits = (
            f"000010100001010000000001{idx + 10:08b}"
            if idx % 2 == 0
            else "00100000000000010000110110111000" + "0" * 88 + f"{idx + 1:08b}"
        )
        # Valid EPS NAS security-protected & ciphered PDU header (0x27 + 4B MAC + 1B SN + 36B ciphered payload)
        nas_pdu = (
            bytes([0x27, 0xA1, 0xB2, 0xC3, (0xD0 + idx) & 0xFF, idx & 0xFF, 0xAA])
            + bytes([(0x31 + idx * 13 + j * 7) & 0xFF for j in range(35)])
        ).hex().upper()
        item_val: dict[str, Any] = {
            "e-RAB-ID": 5 + idx,
            "e-RABlevelQoSParameters": qos,
            "transportLayerAddress": tla_bits,
            "gTP-TEID": f"102030{idx + 1:02X}",
            "nAS-PDU": nas_pdu,
        }
        erab_items.append(
            {
                "id": 52,  # id-E-RABToBeSetupItemCtxtSUReq
                "criticality": "reject",
                "value": item_val,
            }
        )

    return {
        "initiatingMessage": {
            "procedureCode": 9,  # id-InitialContextSetup
            "criticality": "reject",
            "value": {
                "protocolIEs": [
                    {"id": 0, "criticality": "reject", "value": 987654321},  # MME-UE-S1AP-ID
                    {"id": 8, "criticality": "reject", "value": 456789},     # eNB-UE-S1AP-ID
                    {
                        "id": 66,  # UEAggregateMaximumBitrate
                        "criticality": "reject",
                        "value": {
                            "uEaggregateMaximumBitRateDL": 1_000_000_000,
                            "uEaggregateMaximumBitRateUL": 200_000_000,
                        },
                    },
                    {"id": 24, "criticality": "reject", "value": erab_items},
                    {
                        "id": 107,  # UESecurityCapabilities
                        "criticality": "reject",
                        "value": {
                            "encryptionAlgorithms": "1110000000000000",
                            "integrityProtectionAlgorithms": "1110000000000000",
                        },
                    },
                    {
                        "id": 73,  # SecurityKey (256 bits)
                        "criticality": "reject",
                        "value": "10110010" * 32,
                    },
                    {
                        "id": 41,  # HandoverRestrictionList
                        "criticality": "ignore",
                        "value": {
                            "servingPLMN": "64F000",
                            "equivalentPLMNs": ["64F010", "64F020", "00F110"],
                        },
                    },
                ]
            },
        }
    }


def build_s1ap_handover_req(transparent_container_hex: str) -> dict[str, Any]:
    """~1.2KB HandoverRequest: 12 E-RABs + large Source-ToTarget-TransparentContainer + SecurityContext."""
    erab_items = []
    for idx in range(12):
        qos: dict[str, Any] = {
            "qCI": 1 if idx < 2 else (5 if idx < 4 else 9),
            "allocationRetentionPriority": {
                "priorityLevel": 1 + (idx % 10),
                "pre-emptionCapability": "shall-not-trigger-pre-emption",
                "pre-emptionVulnerability": "not-pre-emptable" if idx < 3 else "pre-emptable",
            },
        }
        if idx < 4:
            qos["gbrQosInformation"] = {
                "e-RAB-MaximumBitrateDL": 100_000_000 + idx * 25_000_000,
                "e-RAB-MaximumBitrateUL": 50_000_000 + idx * 10_000_000,
                "e-RAB-GuaranteedBitrateDL": 20_000_000,
                "e-RAB-GuaranteedBitrateUL": 10_000_000,
            }
        tla_bits = "00100000000000010000110110111000" + "0" * 88 + f"{idx + 16:08b}"
        erab_items.append(
            {
                "id": 27,  # id-E-RABToBeSetupItemHOReq
                "criticality": "reject",
                "value": {
                    "e-RAB-ID": 5 + idx,
                    "transportLayerAddress": tla_bits,
                    "gTP-TEID": f"AA5500{idx + 1:02X}",
                    "e-RABlevelQosParameters": qos,
                },
            }
        )

    return {
        "initiatingMessage": {
            "procedureCode": 1,  # id-HandoverResourceAllocation
            "criticality": "reject",
            "value": {
                "protocolIEs": [
                    {"id": 0, "criticality": "reject", "value": 1234567890},
                    {"id": 1, "criticality": "reject", "value": "intralte"},
                    {"id": 2, "criticality": "ignore", "value": {"radioNetwork": "handover-desirable-for-radio-reason"}},
                    {
                        "id": 66,
                        "criticality": "reject",
                        "value": {
                            "uEaggregateMaximumBitRateDL": 2_000_000_000,
                            "uEaggregateMaximumBitRateUL": 500_000_000,
                        },
                    },
                    {"id": 53, "criticality": "reject", "value": erab_items},
                    {"id": 104, "criticality": "reject", "value": transparent_container_hex},
                    {
                        "id": 107,
                        "criticality": "reject",
                        "value": {
                            "encryptionAlgorithms": "1110000000000000",
                            "integrityProtectionAlgorithms": "1110000000000000",
                        },
                    },
                    {
                        "id": 41,
                        "criticality": "ignore",
                        "value": {
                            "servingPLMN": "64F000",
                            "equivalentPLMNs": ["64F010", "64F020", "00F110", "02F839"],
                        },
                    },
                    {
                        "id": 40,  # SecurityContext
                        "criticality": "reject",
                        "value": {
                            "nextHopChainingCount": 3,
                            "nextHopParameter": "01011010" * 32,
                        },
                    },
                    {
                        "id": 75,  # GUMMEI
                        "criticality": "ignore",
                        "value": {
                            "pLMN-Identity": "64F000",
                            "mME-Group-ID": "8002",
                            "mME-Code": "1F",
                        },
                    },
                ]
            },
        }
    }


# ---------------------------------------------------------------------------
# 2. Realistic LTE RRC (3GPP TS 36.331, UPER) payloads
# ---------------------------------------------------------------------------

def build_lte_bcch_sib1() -> dict[str, Any]:
    """~65B LTE BCCH-DL-SCH-Message (SystemInformationBlockType1) w/ 3 PLMNs, 4 SI schedules, TDD."""
    return {
        "message": {
            "c1": {
                "systemInformationBlockType1": {
                    "cellAccessRelatedInfo": {
                        "plmn-IdentityList": [
                            {
                                "plmn-Identity": {"mcc": [4, 6, 0], "mnc": [0, 0]},
                                "cellReservedForOperatorUse": "notReserved",
                            },
                            {
                                "plmn-Identity": {"mcc": [4, 6, 0], "mnc": [0, 1]},
                                "cellReservedForOperatorUse": "notReserved",
                            },
                            {
                                "plmn-Identity": {"mcc": [4, 6, 0], "mnc": [1, 1]},
                                "cellReservedForOperatorUse": "reserved",
                            },
                        ],
                        "trackingAreaCode": "0001101000101011",
                        "cellIdentity": "0001001000110100010101100111",
                        "cellBarred": "notBarred",
                        "intraFreqReselection": "allowed",
                        "csg-Indication": False,
                    },
                    "cellSelectionInfo": {"q-RxLevMin": -64, "q-RxLevMinOffset": 2},
                    "p-Max": 23,
                    "freqBandIndicator": 41,
                    "schedulingInfoList": [
                        {"si-Periodicity": "rf16", "sib-MappingInfo": []},
                        {"si-Periodicity": "rf32", "sib-MappingInfo": ["sibType3", "sibType4"]},
                        {"si-Periodicity": "rf64", "sib-MappingInfo": ["sibType5", "sibType6", "sibType7"]},
                        {"si-Periodicity": "rf128", "sib-MappingInfo": ["sibType8", "sibType9"]},
                    ],
                    "tdd-Config": {"subframeAssignment": "sa2", "specialSubframePatterns": "ssp7"},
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


def build_lte_uldcch_meas_rpt() -> dict[str, Any]:
    """~150B LTE UL-DCCH-Message (MeasurementReport) w/ 16 E-UTRA neighbor cells."""
    neighs = []
    for i in range(8):
        entry: dict[str, Any] = {
            "physCellId": (10 + i * 31) % 504,
            "measResult": {
                "rsrpResult": 35 + (i * 3) % 55,
                "rsrqResult": 12 + (i * 2) % 20,
            },
        }
        if i % 2 == 0:
            entry["cgi-Info"] = {
                "cellGlobalId": {
                    "plmn-Identity": {"mcc": [4, 6, 0], "mnc": [0, 0]},
                    "cellIdentity": f"00010010001101000101{i + 1:08b}",
                },
                "trackingAreaCode": f"00011010{i + 10:08b}",
                "plmn-IdentityList": [{"mcc": [4, 6, 0], "mnc": [0, 1]}],
            }
        neighs.append(entry)
    return {
        "message": {
            "c1": {
                "measurementReport": {
                    "criticalExtensions": {
                        "c1": {
                            "measurementReport-r8": {
                                "measResults": {
                                    "measId": 3,
                                    "measResultPCell": {"rsrpResult": 62, "rsrqResult": 28},
                                    "measResultNeighCells": {"measResultListEUTRA": neighs},
                                }
                            }
                        }
                    }
                }
            }
        }
    }


def build_lte_dldcch_reconfig() -> dict[str, Any]:
    """~500B LTE DL-DCCH-Message (RRCConnectionReconfiguration): 8 MeasObj + 8 RptCfg + 16 MeasId + 8 DRBs + MAC + NAS."""
    meas_objs = []
    for i in range(8):
        cells = [
            {"cellIndex": j + 1, "physCellId": (20 + i * 50 + j * 7) % 504, "cellIndividualOffset": "dB0"}
            for j in range(8)
        ]
        meas_objs.append(
            {
                "measObjectId": i + 1,
                "measObject": {
                    "measObjectEUTRA": {
                        "carrierFreq": 38950 + i * 200,
                        "allowedMeasBandwidth": "mbw100",
                        "presenceAntennaPort1": True,
                        "neighCellConfig": "01",
                        "offsetFreq": "dB0",
                        "cellsToAddModList": cells,
                    }
                },
            }
        )

    rpt_cfgs = []
    for i in range(8):
        rpt_cfgs.append(
            {
                "reportConfigId": i + 1,
                "reportConfig": {
                    "reportConfigEUTRA": {
                        "triggerType": {
                            "event": {
                                "eventId": {
                                    "eventA3": {"a3-Offset": 4 + (i % 6) * 2, "reportOnLeave": False}
                                }
                                if i % 2 == 0
                                else {
                                    "eventA5": {
                                        "a5-Threshold1": {"threshold-RSRP": 40},
                                        "a5-Threshold2": {"threshold-RSRP": 55 + (i % 6) * 2},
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
                        "reportAmount": "r8",
                    }
                },
            }
        )

    meas_ids = [
        {"measId": i + 1, "measObjectId": (i % 8) + 1, "reportConfigId": (i // 2) + 1}
        for i in range(16)
    ]

    drbs = []
    for i in range(8):
        drbs.append(
            {
                "eps-BearerIdentity": 5 + i,
                "drb-Identity": i + 1,
                "pdcp-Config": {
                    "discardTimer": "ms300" if i < 2 else "infinity",
                    "rlc-AM": {"statusReportRequired": True},
                    "headerCompression": {
                        "rohc": {
                            "maxCID": 15,
                            "profiles": {
                                "profile0x0001": True,
                                "profile0x0002": True,
                                "profile0x0003": False,
                                "profile0x0004": True,
                                "profile0x0006": False,
                                "profile0x0101": False,
                                "profile0x0102": False,
                                "profile0x0103": False,
                                "profile0x0104": False,
                            },
                        }
                    }
                    if i == 0
                    else {"notUsed": None},
                },
                "rlc-Config": {
                    "am": {
                        "ul-AM-RLC": {
                            "t-PollRetransmit": "ms80",
                            "pollPDU": "p32",
                            "pollByte": "kB25",
                            "maxRetxThreshold": "t16",
                        },
                        "dl-AM-RLC": {
                            "t-Reordering": "ms40",
                            "t-StatusProhibit": "ms35",
                        },
                    }
                },
                "logicalChannelIdentity": 3 + i,
                "logicalChannelConfig": {
                    "ul-SpecificParameters": {
                        "priority": 4 + (i % 6) * 2,
                        "prioritisedBitRate": "kBps64",
                        "bucketSizeDuration": "ms100",
                        "logicalChannelGroup": i % 4,
                    }
                },
            }
        )

    nas_list = [
        (bytes([0x27, 0x11, 0x22, 0x33, 0x44, 0x01]) + bytes([(0x40 + k * 11) & 0xFF for k in range(42)])).hex().upper(),
        (bytes([0x27, 0x55, 0x66, 0x77, 0x88, 0x02]) + bytes([(0x80 + k * 7) & 0xFF for k in range(30)])).hex().upper(),
    ]

    return {
        "message": {
            "c1": {
                "rrcConnectionReconfiguration": {
                    "rrc-TransactionIdentifier": 2,
                    "criticalExtensions": {
                        "c1": {
                            "rrcConnectionReconfiguration-r8": {
                                "measConfig": {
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
                                },
                                "dedicatedInfoNASList": nas_list,
                                "radioResourceConfigDedicated": {
                                    "srb-ToAddModList": [
                                        {
                                            "srb-Identity": 1,
                                            "rlc-Config": {"defaultValue": None},
                                            "logicalChannelConfig": {"defaultValue": None},
                                        },
                                        {
                                            "srb-Identity": 2,
                                            "rlc-Config": {"defaultValue": None},
                                            "logicalChannelConfig": {"defaultValue": None},
                                        },
                                    ],
                                    "drb-ToAddModList": drbs,
                                    "mac-MainConfig": {
                                        "explicitValue": {
                                            "ul-SCH-Config": {
                                                "maxHARQ-Tx": "n5",
                                                "periodicBSR-Timer": "sf20",
                                                "retxBSR-Timer": "sf320",
                                                "ttiBundling": False,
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
                                    },
                                },
                            }
                        }
                    },
                }
            }
        }
    }


def build_lte_ue_cap() -> dict[str, Any]:
    """~450B LTE UE-EUTRA-Capability: 32 bands + 32x32 inter-freq measurement gap matrix."""
    bands = [
        1, 2, 3, 4, 5, 7, 8, 12, 13, 14, 17, 18, 19, 20, 25, 26,
        28, 29, 30, 32, 33, 34, 38, 39, 40, 41, 42, 43, 44, 46, 48, 64,
    ]
    supported_bands = [{"bandEUTRA": b, "halfDuplex": False} for b in bands]
    meas_band_list = []
    for i in range(len(bands)):
        inter_freq = [{"interFreqNeedForGaps": (i != j)} for j in range(len(bands))]
        inter_rat = [{"interRAT-NeedForGaps": True} for _ in range(8)]
        meas_band_list.append(
            {
                "interFreqBandList": inter_freq,
                "interRAT-BandList": inter_rat,
            }
        )
    return {
        "accessStratumRelease": "rel15",
        "ue-Category": 4,
        "pdcp-Parameters": {
            "supportedROHC-Profiles": {
                "profile0x0001-r15": True,
                "profile0x0002-r15": True,
                "profile0x0003-r15": False,
                "profile0x0004-r15": True,
                "profile0x0006-r15": False,
                "profile0x0101-r15": False,
                "profile0x0102-r15": False,
                "profile0x0103-r15": False,
                "profile0x0104-r15": False,
            },
            "maxNumberROHC-ContextSessions": "cs16",
        },
        "phyLayerParameters": {
            "ue-TxAntennaSelectionSupported": True,
            "ue-SpecificRefSigsSupported": True,
        },
        "rf-Parameters": {"supportedBandListEUTRA": supported_bands},
        "measParameters": {"bandListEUTRA": meas_band_list},
        "featureGroupIndicators": "11111110110111001011100011100110",
        "interRAT-Parameters": {},
    }


# ---------------------------------------------------------------------------
# 3. Realistic NR RRC (3GPP TS 38.331, UPER) payloads
# ---------------------------------------------------------------------------

def build_nr_bcch_sib1() -> dict[str, Any]:
    """~150B NR BCCH-DL-SCH-Message (SIB1): 3 PLMNs, ServingCellConfigCommonSIB, TDD, Timers."""
    return {
        "message": {
            "c1": {
                "systemInformationBlockType1": {
                    "cellSelectionInfo": {
                        "q-RxLevMin": -62,
                        "q-RxLevMinOffset": 2,
                        "q-QualMin": -20,
                    },
                    "cellAccessRelatedInfo": {
                        "plmn-IdentityInfoList": [
                            {
                                "plmn-IdentityList": [
                                    {"mcc": [4, 6, 0], "mnc": [0, 0]},
                                    {"mcc": [4, 6, 0], "mnc": [1, 5]},
                                ],
                                "trackingAreaCode": "000100100011010001010110",
                                "ranac": 12,
                                "cellIdentity": "000100100011010001010110011110001001",
                                "cellReservedForOperatorUse": "notReserved",
                            },
                            {
                                "plmn-IdentityList": [{"mcc": [4, 6, 0], "mnc": [0, 1]}],
                                "trackingAreaCode": "000100100011010001010111",
                                "cellIdentity": "000100100011010001010110011110001010",
                                "cellReservedForOperatorUse": "notReserved",
                            },
                        ],
                        "cellReservedForOtherUse": "true",
                    },
                    "connEstFailureControl": {
                        "connEstFailCount": "n3",
                        "connEstFailOffsetValidity": "s120",
                        "connEstFailOffset": 4,
                    },
                    "si-SchedulingInfo": {
                        "schedulingInfoList": [
                            {
                                "si-BroadcastStatus": "broadcasting",
                                "si-Periodicity": "rf16",
                                "sib-MappingInfo": [
                                    {"type": "sibType2", "valueTag": 5},
                                    {"type": "sibType3", "valueTag": 7},
                                ],
                            },
                            {
                                "si-BroadcastStatus": "broadcasting",
                                "si-Periodicity": "rf32",
                                "sib-MappingInfo": [
                                    {"type": "sibType4", "valueTag": 11},
                                    {"type": "sibType5", "valueTag": 13},
                                ],
                            },
                        ],
                        "si-WindowLength": "s20",
                    },
                    "servingCellConfigCommon": {
                        "downlinkConfigCommon": {
                            "frequencyInfoDL": {
                                "frequencyBandList": [{"freqBandIndicatorNR": 78}],
                                "offsetToPointA": 24,
                                "scs-SpecificCarrierList": [
                                    {
                                        "offsetToCarrier": 0,
                                        "subcarrierSpacing": "kHz30",
                                        "carrierBandwidth": 273,
                                    }
                                ],
                            },
                            "initialDownlinkBWP": {
                                "genericParameters": {
                                    "locationAndBandwidth": 13750,
                                    "subcarrierSpacing": "kHz30",
                                }
                            },
                            "bcch-Config": {"modificationPeriodCoeff": "n4"},
                            "pcch-Config": {
                                "defaultPagingCycle": "rf128",
                                "nAndPagingFrameOffset": {"quarterT": 1},
                                "ns": "two",
                            },
                        },
                        "uplinkConfigCommon": {
                            "frequencyInfoUL": {
                                "frequencyBandList": [{"freqBandIndicatorNR": 78}],
                                "scs-SpecificCarrierList": [
                                    {
                                        "offsetToCarrier": 0,
                                        "subcarrierSpacing": "kHz30",
                                        "carrierBandwidth": 273,
                                    }
                                ],
                                "p-Max": 23,
                            },
                            "initialUplinkBWP": {
                                "genericParameters": {
                                    "locationAndBandwidth": 13750,
                                    "subcarrierSpacing": "kHz30",
                                }
                            },
                            "timeAlignmentTimerCommon": "infinity",
                        },
                        "ssb-PositionsInBurst": {
                            "inOneGroup": "11111111",
                            "groupPresence": "10000000",
                        },
                        "ssb-PeriodicityServingCell": "ms20",
                        "tdd-UL-DL-ConfigurationCommon": {
                            "referenceSubcarrierSpacing": "kHz30",
                            "pattern1": {
                                "dl-UL-TransmissionPeriodicity": "ms5",
                                "nrofDownlinkSlots": 7,
                                "nrofDownlinkSymbols": 6,
                                "nrofUplinkSlots": 2,
                                "nrofUplinkSymbols": 4,
                            },
                        },
                        "ss-PBCH-BlockPower": 18,
                    },
                    "ims-EmergencySupport": "true",
                    "ue-TimersAndConstants": {
                        "t300": "ms1000",
                        "t301": "ms1000",
                        "t310": "ms1000",
                        "n310": "n10",
                        "t311": "ms10000",
                        "n311": "n1",
                        "t319": "ms1000",
                    },
                    "useFullResumeID": "true",
                }
            }
        }
    }


def build_nr_uldcch_meas_rpt() -> dict[str, Any]:
    """~260B NR UL-DCCH-Message (MeasurementReport): serving + 12 NR neighbor cells x 4 SSB beams."""
    neighs = []
    for c in range(8):
        ssb_list = [
            {
                "ssb-Index": b,
                "ssb-Results": {
                    "rsrp": 50 + (c * 3 + b * 5) % 60,
                    "rsrq": 40 + (c + b * 3) % 45,
                    "sinr": 55 + (c * 2 + b * 4) % 50,
                },
            }
            for b in range(8)
        ]
        neighs.append(
            {
                "physCellId": (15 + c * 67) % 1008,
                "measResult": {
                    "cellResults": {
                        "resultsSSB-Cell": {
                            "rsrp": 65 + (c * 2) % 45,
                            "rsrq": 52 + (c * 3) % 35,
                            "sinr": 70 + (c * 4) % 40,
                        }
                    },
                    "rsIndexResults": {"resultsSSB-Indexes": ssb_list},
                },
            }
        )

    return {
        "message": {
            "c1": {
                "measurementReport": {
                    "criticalExtensions": {
                        "measurementReport": {
                            "measResults": {
                                "measId": 5,
                                "measResultServingMOList": [
                                    {
                                        "servCellId": 0,
                                        "measResultServingCell": {
                                            "physCellId": 108,
                                            "measResult": {
                                                "cellResults": {
                                                    "resultsSSB-Cell": {
                                                        "rsrp": 96,
                                                        "rsrq": 80,
                                                        "sinr": 95,
                                                    }
                                                },
                                                "rsIndexResults": {
                                                    "resultsSSB-Indexes": [
                                                        {
                                                            "ssb-Index": b,
                                                            "ssb-Results": {
                                                                "rsrp": 92 + b,
                                                                "rsrq": 76 + b,
                                                                "sinr": 90 + b,
                                                            },
                                                        }
                                                        for b in range(4)
                                                    ]
                                                },
                                            },
                                        },
                                    }
                                ],
                                "measResultNeighCells": {"measResultListNR": neighs},
                            }
                        }
                    }
                }
            }
        }
    }


def build_nr_cell_group_cfg() -> dict[str, Any]:
    """~480B NR CellGroupConfig: 6 RLC bearers + MAC + PHY + SpCell w/ 2 BWPs, CORESETs, SearchSpaces + 2 SCells."""
    rlc_bearers = []
    # SRB1, SRB2
    for srb in (1, 2):
        rlc_bearers.append(
            {
                "logicalChannelIdentity": srb,
                "servedRadioBearer": {"srb-Identity": srb},
                "rlc-Config": {
                    "am": {
                        "ul-AM-RLC": {
                            "sn-FieldLength": "size12",
                            "t-PollRetransmit": "ms45",
                            "pollPDU": "infinity",
                            "pollByte": "infinity",
                            "maxRetxThreshold": "t8",
                        },
                        "dl-AM-RLC": {
                            "sn-FieldLength": "size12",
                            "t-Reassembly": "ms35",
                            "t-StatusProhibit": "ms10",
                        },
                    }
                },
                "mac-LogicalChannelConfig": {
                    "ul-SpecificParameters": {
                        "priority": srb,
                        "prioritisedBitRate": "infinity",
                        "bucketSizeDuration": "ms50",
                        "logicalChannelGroup": 0,
                        "schedulingRequestID": 0,
                        "logicalChannelSR-Mask": False,
                        "logicalChannelSR-DelayTimerApplied": False,
                    }
                },
            }
        )
    # DRB1..DRB8
    for drb in range(1, 9):
        rlc_bearers.append(
            {
                "logicalChannelIdentity": 3 + drb,
                "servedRadioBearer": {"drb-Identity": drb},
                "rlc-Config": {
                    "am": {
                        "ul-AM-RLC": {
                            "sn-FieldLength": "size18",
                            "t-PollRetransmit": "ms80",
                            "pollPDU": "p64",
                            "pollByte": "kB125",
                            "maxRetxThreshold": "t16",
                        },
                        "dl-AM-RLC": {
                            "sn-FieldLength": "size18",
                            "t-Reassembly": "ms40",
                            "t-StatusProhibit": "ms25",
                        },
                    }
                },
                "mac-LogicalChannelConfig": {
                    "ul-SpecificParameters": {
                        "priority": 4 + (drb % 6) * 2,
                        "prioritisedBitRate": "kBps128",
                        "bucketSizeDuration": "ms100",
                        "allowedSCS-List": ["kHz30"],
                        "logicalChannelGroup": drb % 8,
                        "schedulingRequestID": 0,
                        "logicalChannelSR-Mask": False,
                        "logicalChannelSR-DelayTimerApplied": True,
                    }
                },
            }
        )

    def make_bwp_dl(bwp_id: int, loc_bw: int) -> dict[str, Any]:
        return {
            "bwp-Id": bwp_id,
            "bwp-Common": {
                "genericParameters": {
                    "locationAndBandwidth": loc_bw,
                    "subcarrierSpacing": "kHz30",
                }
            },
            "bwp-Dedicated": {
                "pdcch-Config": {
                    "setup": {
                        "controlResourceSetToAddModList": [
                            {
                                "controlResourceSetId": (bwp_id * 2 - 1) % 11 + 1,
                                "frequencyDomainResources": "111111111111111111111111111111111111111111111",
                                "duration": 2,
                                "cce-REG-MappingType": {"nonInterleaved": None},
                                "precoderGranularity": "sameAsREG-bundle",
                                "pdcch-DMRS-ScramblingID": 100 + bwp_id * 17,
                            },
                            {
                                "controlResourceSetId": (bwp_id * 2) % 11 + 1,
                                "frequencyDomainResources": "111111111111111111110000000000000000000000000",
                                "duration": 1,
                                "cce-REG-MappingType": {"nonInterleaved": None},
                                "precoderGranularity": "allContiguousRBs",
                                "pdcch-DMRS-ScramblingID": 200 + bwp_id * 19,
                            },
                        ],
                        "searchSpacesToAddModList": [
                            {
                                "searchSpaceId": bwp_id * 2,
                                "controlResourceSetId": (bwp_id * 2 - 1) % 11 + 1,
                                "monitoringSlotPeriodicityAndOffset": {"sl1": None},
                                "monitoringSymbolsWithinSlot": "10000000000000",
                                "nrofCandidates": {
                                    "aggregationLevel1": "n4",
                                    "aggregationLevel2": "n4",
                                    "aggregationLevel4": "n2",
                                    "aggregationLevel8": "n1",
                                    "aggregationLevel16": "n0",
                                },
                                "searchSpaceType": {
                                    "ue-Specific": {"dci-Formats": "formats0-1-And-1-1"}
                                },
                            },
                            {
                                "searchSpaceId": bwp_id * 2 + 1,
                                "controlResourceSetId": (bwp_id * 2) % 11 + 1,
                                "monitoringSlotPeriodicityAndOffset": {"sl2": 0},
                                "monitoringSymbolsWithinSlot": "10000001000000",
                                "nrofCandidates": {
                                    "aggregationLevel1": "n2",
                                    "aggregationLevel2": "n2",
                                    "aggregationLevel4": "n2",
                                    "aggregationLevel8": "n1",
                                    "aggregationLevel16": "n0",
                                },
                                "searchSpaceType": {
                                    "ue-Specific": {"dci-Formats": "formats0-1-And-1-1"}
                                },
                            },
                        ],
                    }
                }
            },
        }

    return {
        "cellGroupId": 0,
        "rlc-BearerToAddModList": rlc_bearers,
        "mac-CellGroupConfig": {
            "drx-Config": {
                "setup": {
                    "drx-onDurationTimer": {"milliSeconds": "ms10"},
                    "drx-InactivityTimer": "ms80",
                    "drx-HARQ-RTT-TimerDL": 56,
                    "drx-HARQ-RTT-TimerUL": 56,
                    "drx-RetransmissionTimerDL": "sl16",
                    "drx-RetransmissionTimerUL": "sl16",
                    "drx-LongCycleStartOffset": {"ms160": 12},
                    "drx-SlotOffset": 0,
                }
            },
            "schedulingRequestConfig": {
                "schedulingRequestToAddModList": [
                    {
                        "schedulingRequestId": 0,
                        "sr-ProhibitTimer": "ms16",
                        "sr-TransMax": "n16",
                    }
                ]
            },
            "bsr-Config": {
                "periodicBSR-Timer": "sf20",
                "retxBSR-Timer": "sf320",
            },
            "tag-Config": {
                "tag-ToAddModList": [{"tag-Id": 0, "timeAlignmentTimer": "infinity"}]
            },
            "phr-Config": {
                "setup": {
                    "phr-PeriodicTimer": "sf200",
                    "phr-ProhibitTimer": "sf100",
                    "phr-Tx-PowerFactorChange": "dB3",
                    "multiplePHR": False,
                    "dummy": False,
                    "phr-Type2OtherCell": False,
                    "phr-ModeOtherCG": "real",
                }
            },
            "skipUplinkTxDynamic": False,
        },
        "physicalCellGroupConfig": {
            "harq-ACK-SpatialBundlingPUCCH": "true",
            "harq-ACK-SpatialBundlingPUSCH": "true",
            "p-NR-FR1": 23,
            "pdsch-HARQ-ACK-Codebook": "dynamic",
        },
        "spCellConfig": {
            "servCellIndex": 0,
            "reconfigurationWithSync": {
                "newUE-Identity": 16384,
                "t304": "ms1000",
            },
            "spCellConfigDedicated": {
                "downlinkBWP-ToAddModList": [
                    make_bwp_dl(1, 13750),
                    make_bwp_dl(2, 28875),
                    make_bwp_dl(3, 13750),
                    make_bwp_dl(4, 28875),
                ],
                "firstActiveDownlinkBWP-Id": 1,
                "bwp-InactivityTimer": "ms100",
                "defaultDownlinkBWP-Id": 1,
                "tag-Id": 0,
            },
        },
        "sCellToAddModList": [
            {
                "sCellIndex": sc,
                "sCellConfigDedicated": {
                    "downlinkBWP-ToAddModList": [make_bwp_dl(1, 28875), make_bwp_dl(2, 13750)],
                    "firstActiveDownlinkBWP-Id": 1,
                    "bwp-InactivityTimer": "ms100",
                    "defaultDownlinkBWP-Id": 1,
                    "tag-Id": 0,
                },
            }
            for sc in range(1, 5)
        ],
    }


def build_nr_dldcch_reconfig(master_cell_group_hex: str) -> dict[str, Any]:
    """~850B NR DL-DCCH-Message (RRCReconfiguration): RadioBearerConfig + MeasConfig + nested masterCellGroup + NAS."""
    drbs = []
    for i in range(1, 5):
        drbs.append(
            {
                "cnAssociation": {
                    "sdap-Config": {
                        "pdu-Session": i,
                        "sdap-HeaderDL": "present" if i == 1 else "absent",
                        "sdap-HeaderUL": "present" if i == 1 else "absent",
                        "defaultDRB": i == 1,
                        "mappedQoS-FlowsToAdd": [i * 2 - 1, i * 2],
                    }
                },
                "drb-Identity": i,
                "pdcp-Config": {
                    "drb": {
                        "discardTimer": "ms300" if i <= 2 else "infinity",
                        "pdcp-SN-SizeUL": "len18bits",
                        "pdcp-SN-SizeDL": "len18bits",
                        "headerCompression": {"notUsed": None},
                        "statusReportRequired": "true",
                    },
                    "t-Reordering": "ms100",
                },
            }
        )

    meas_objs = []
    for i in range(4):
        meas_objs.append(
            {
                "measObjectId": i + 1,
                "measObject": {
                    "measObjectNR": {
                        "ssbFrequency": 627264 + i * 1920,
                        "ssbSubcarrierSpacing": "kHz30",
                        "smtc1": {
                            "periodicityAndOffset": {"sf20": i * 2},
                            "duration": "sf2",
                        },
                        "refFreqCSI-RS": 627264 + i * 1920,
                        "referenceSignalConfig": {
                            "ssb-ConfigMobility": {
                                "ssb-ToMeasure": {"setup": {"mediumBitmap": "11111111"}},
                                "deriveSSB-IndexFromCell": True,
                            }
                        },
                        "absThreshSS-BlocksConsolidation": {"thresholdRSRP": 55, "thresholdRSRQ": 40},
                        "nrofSS-BlocksToAverage": 4,
                        "quantityConfigIndex": 1,
                        "offsetMO": {},
                        "cellsToAddModList": [
                            {"physCellId": 100 + i * 20 + j, "cellIndividualOffset": {}}
                            for j in range(4)
                        ],
                    }
                },
            }
        )

    rpt_cfgs = []
    for i in range(4):
        rpt_cfgs.append(
            {
                "reportConfigId": i + 1,
                "reportConfig": {
                    "reportConfigNR": {
                        "reportType": {
                            "eventTriggered": {
                                "eventId": {
                                    "eventA3": {
                                        "a3-Offset": {"rsrp": 4 + i},
                                        "reportOnLeave": False,
                                        "hysteresis": 4,
                                        "timeToTrigger": "ms320",
                                        "useAllowedCellList": False,
                                    }
                                },
                                "rsType": "ssb",
                                "reportInterval": "ms480",
                                "reportAmount": "r8",
                                "reportQuantityCell": {"rsrp": True, "rsrq": True, "sinr": True},
                                "maxReportCells": 8,
                                "reportQuantityRS-Indexes": {"rsrp": True, "rsrq": True, "sinr": False},
                                "maxNrofRS-IndexesToReport": 4,
                                "includeBeamMeasurements": True,
                            }
                        }
                    }
                },
            }
        )

    meas_ids = [
        {"measId": i + 1, "measObjectId": (i % 4) + 1, "reportConfigId": (i // 2) + 1}
        for i in range(8)
    ]

    nas_list = [
        (bytes([0x7E, 0x02, 0x11, 0x22, 0x33, 0x44, 0x01]) + bytes([(0x5A + k * 9) & 0xFF for k in range(49)])).hex().upper(),
        (bytes([0x7E, 0x02, 0x55, 0x66, 0x77, 0x88, 0x02]) + bytes([(0x3C + k * 5) & 0xFF for k in range(33)])).hex().upper(),
    ]

    return {
        "message": {
            "c1": {
                "rrcReconfiguration": {
                    "rrc-TransactionIdentifier": 1,
                    "criticalExtensions": {
                        "rrcReconfiguration": {
                            "radioBearerConfig": {
                                "srb-ToAddModList": [
                                    {"srb-Identity": 1},
                                    {"srb-Identity": 2},
                                ],
                                "drb-ToAddModList": drbs,
                                "securityConfig": {
                                    "securityAlgorithmConfig": {
                                        "cipheringAlgorithm": "nea2",
                                        "integrityProtAlgorithm": "nia2",
                                    },
                                    "keyToUse": "master",
                                },
                            },
                            "measConfig": {
                                "measObjectToAddModList": meas_objs,
                                "reportConfigToAddModList": rpt_cfgs,
                                "measIdToAddModList": meas_ids,
                                "quantityConfig": {
                                    "quantityConfigNR-List": [
                                        {
                                            "quantityConfigCell": {
                                                "ssb-FilterConfig": {
                                                    "filterCoefficientRSRP": "fc4",
                                                    "filterCoefficientRSRQ": "fc4",
                                                    "filterCoefficientRS-SINR": "fc4",
                                                },
                                                "csi-RS-FilterConfig": {
                                                    "filterCoefficientRSRP": "fc4",
                                                    "filterCoefficientRSRQ": "fc4",
                                                    "filterCoefficientRS-SINR": "fc4",
                                                },
                                            }
                                        }
                                    ]
                                },
                            },
                            "nonCriticalExtension": {
                                "masterCellGroup": master_cell_group_hex,
                                "dedicatedNAS-MessageList": nas_list,
                                "masterKeyUpdate": {
                                    "keySetChangeIndicator": False,
                                    "nextHopChainingCount": 2,
                                },
                            },
                        }
                    },
                }
            }
        }
    }


def build_nr_ue_cap() -> dict[str, Any]:
    """~1.2KB NR UE-NR-Capability: 24 BandNR + dense Phy-ParametersCommon sparse bitmaps + FeatureSets."""
    nr_bands = [
        1, 2, 3, 5, 7, 8, 12, 20, 25, 28, 38, 40,
        41, 48, 66, 71, 77, 78, 79, 257, 258, 260, 261, 34,
    ]
    band_list = []
    for idx, b in enumerate(nr_bands):
        is_fr2 = b >= 257
        entry: dict[str, Any] = {
            "bandNR": b,
            "modifiedMPR-Behaviour": "10100101",
            "multipleTCI": "supported",
            "bwp-WithoutRestriction": "supported",
            "bwp-SameNumerology": "upto4",
            "pusch-256QAM": "supported",
            "ue-PowerClass": "pc2" if b in (41, 77, 78, 79) else "pc3",
            "rateMatchingLTE-CRS": "supported",
            "channelBWs-DL": (
                {"fr2": {"scs-60kHz": "111", "scs-120kHz": "111"}}
                if is_fr2
                else {"fr1": {"scs-15kHz": "1111100000", "scs-30kHz": "1111111111", "scs-60kHz": "1111100000"}}
            ),
            "channelBWs-UL": (
                {"fr2": {"scs-60kHz": "111", "scs-120kHz": "111"}}
                if is_fr2
                else {"fr1": {"scs-15kHz": "1111100000", "scs-30kHz": "1111111111", "scs-60kHz": "1111100000"}}
            ),
        }
        if idx % 2 == 0:
            entry["extendedCP"] = "supported"
            entry["crossCarrierScheduling-SameSCS"] = "supported"
        band_list.append(entry)

    fs_dl = [
        {
            "featureSetListPerDownlinkCC": [1 + (i % 8), 1 + ((i + 1) % 8)],
            "scalingFactor": "f0p8",
            "pdcch-MonitoringAnyOccasions": "withoutDCI-Gap",
            "ue-SpecificUL-DL-Assignment": "supported",
        }
        for i in range(12)
    ]
    fs_dl_cc = [
        {
            "supportedSubcarrierSpacingDL": "kHz30" if i < 6 else "kHz120",
            "supportedBandwidthDL": {"fr1": "mhz100"} if i < 6 else {"fr2": "mhz100"},
            "maxNumberMIMO-LayersPDSCH": "fourLayers" if i < 6 else "twoLayers",
            "supportedModulationOrderDL": "qam256",
        }
        for i in range(8)
    ]
    fs_ul = [
        {
            "featureSetListPerUplinkCC": [1 + (i % 8)],
            "scalingFactor": "f0p8",
            "searchSpaceSharingCA-UL": "supported",
        }
        for i in range(12)
    ]
    fs_ul_cc = [
        {
            "supportedSubcarrierSpacingUL": "kHz30" if i < 6 else "kHz120",
            "supportedBandwidthUL": {"fr1": "mhz100"} if i < 6 else {"fr2": "mhz100"},
            "mimo-CB-PUSCH": {
                "maxNumberMIMO-LayersCB-PUSCH": "twoLayers",
                "maxNumberSRS-ResourcePerSet": 2,
            },
            "supportedModulationOrderUL": "qam256",
        }
        for i in range(8)
    ]

    # Band combinations (64 realistic 5G CA/EN-DC combos -> ~1.2KB realistic flagship 5G UE capability)
    band_combos = [
        {
            "bandList": [
                {
                    "nr": {
                        "bandNR": 78,
                        "ca-BandwidthClassDL-NR": "a",
                        "ca-BandwidthClassUL-NR": "a",
                    }
                },
                {
                    "nr": {
                        "bandNR": nr_bands[i % 16],
                        "ca-BandwidthClassDL-NR": "a",
                    }
                },
                {
                    "nr": {
                        "bandNR": nr_bands[(i + 5) % 20],
                        "ca-BandwidthClassDL-NR": "a",
                    }
                },
            ],
            "featureSetCombination": (i % 8),
            "supportedBandwidthCombinationSet": "10000000",
        }
        for i in range(64)
    ]

    fs_combos = [
        [
            [
                {"nr": {"downlinkSetNR": 1 + (i % 12), "uplinkSetNR": 1 + (i % 12)}},
                {"nr": {"downlinkSetNR": 1 + ((i + 3) % 12), "uplinkSetNR": 0}},
                {"nr": {"downlinkSetNR": 1 + ((i + 6) % 12), "uplinkSetNR": 0}},
            ]
        ]
        for i in range(8)
    ]

    return {
        "accessStratumRelease": "rel16",
        "pdcp-Parameters": {
            "supportedROHC-Profiles": {
                "profile0x0000": True,
                "profile0x0001": True,
                "profile0x0002": True,
                "profile0x0003": False,
                "profile0x0004": True,
                "profile0x0006": False,
                "profile0x0101": False,
                "profile0x0102": False,
                "profile0x0103": False,
                "profile0x0104": False,
            },
            "maxNumberROHC-ContextSessions": "cs16",
            "uplinkOnlyROHC-Profiles": "supported",
            "continueROHC-Context": "supported",
            "outOfOrderDelivery": "supported",
            "shortSN": "supported",
            "pdcp-DuplicationSRB": "supported",
        },
        "rlc-Parameters": {
            "am-WithShortSN": "supported",
            "um-WithShortSN": "supported",
            "um-WithLongSN": "supported",
        },
        "mac-Parameters": {
            "mac-ParametersCommon": {
                "lcp-Restriction": "supported",
                "lch-ToSCellRestriction": "supported",
                "recommendedBitRate": "supported",
                "preEmptiveBSR-r16": "supported",
            },
            "mac-ParametersXDD-Diff": {
                "skipUplinkTxDynamic": "supported",
                "logicalChannelSR-DelayTimer": "supported",
                "longDRX-Cycle": "supported",
                "shortDRX-Cycle": "supported",
                "multipleSR-Configurations": "supported",
                "multipleConfiguredGrants": "supported",
            },
        },
        "phy-Parameters": {
            "phy-ParametersCommon": {
                "csi-RS-CFRA-ForHO": "supported",
                "dynamicPRB-BundlingDL": "supported",
                "sp-CSI-ReportPUCCH": "supported",
                "precoderGranularityCORESET": "supported",
                "dynamicHARQ-ACK-Codebook": "supported",
                "semiStaticHARQ-ACK-Codebook": "supported",
                "spatialBundlingHARQ-ACK": "supported",
                "dynamicBetaOffsetInd-HARQ-ACK-CSI": "supported",
                "ra-Type0-PUSCH": "supported",
                "dynamicSwitchRA-Type0-1-PDSCH": "supported",
                "dynamicSwitchRA-Type0-1-PUSCH": "supported",
                "pdsch-MappingTypeA": "supported",
                "pdsch-MappingTypeB": "supported",
                "interleavingVRB-ToPRB-PDSCH": "supported",
                "interSlotFreqHopping-PUSCH": "supported",
                "type1-PUSCH-RepetitionMultiSlots": "supported",
                "type2-PUSCH-RepetitionMultiSlots": "supported",
                "pusch-RepetitionMultiSlots": "supported",
                "pdsch-RepetitionMultiSlots": "supported",
                "downlinkSPS": "supported",
                "configuredUL-GrantType1": "supported",
                "configuredUL-GrantType2": "supported",
                "pre-EmptIndication-DL": "supported",
                "cbg-TransIndication-DL": "supported",
                "cbg-TransIndication-UL": "supported",
                "cbg-FlushIndication-DL": "supported",
                "dynamicHARQ-ACK-CodeB-CBG-Retx-DL": "supported",
                "rateMatchingResrcSetSemi-Static": "supported",
                "rateMatchingResrcSetDynamic": "supported",
                "bwp-SwitchingDelay": "type1",
            },
            "phy-ParametersFRX-Diff": {
                "dynamicSFI": "supported",
                "twoFL-DMRS": "10",
                "supportedDMRS-TypeDL": "type1And2",
                "supportedDMRS-TypeUL": "type1And2",
                "semiOpenLoopCSI": "supported",
                "csi-ReportWithoutPMI": "supported",
                "csi-ReportWithoutCQI": "supported",
                "onePortsPTRS": "10",
                "twoPUCCH-F0-2-ConsecSymbols": "supported",
                "pucch-F2-WithFH": "supported",
                "pucch-F3-WithFH": "supported",
                "pucch-F4-WithFH": "supported",
                "pucch-F0-2WithoutFH": "notSupported",
            },
        },
        "rf-Parameters": {
            "supportedBandListNR": band_list,
            "supportedBandCombinationList": band_combos,
        },
        "featureSets": {
            "featureSetsDownlink": fs_dl,
            "featureSetsDownlinkPerCC": fs_dl_cc,
            "featureSetsUplink": fs_ul,
            "featureSetsUplinkPerCC": fs_ul_cc,
        },
        "featureSetCombinations": fs_combos,
    }


def main() -> int:
    if not TRACER_CLI.exists():
        raise FileNotFoundError(f"Missing {TRACER_CLI}; run `cargo build --release -p vasn-tracer-cli`")

    # Encode CellGroupConfig first so RRCReconfiguration embeds a 100% real masterCellGroup payload!
    print("[1/3] Encoding inner NR CellGroupConfig for nested RRCReconfiguration...")
    nr_cell_group_val = build_nr_cell_group_cfg()
    nr_cell_group_hex = _encode_via_tracer("nr-rrc", "uper", "CellGroupConfig", nr_cell_group_val)

    # Encode a realistic 512B transparent container payload for S1AP HandoverRequest
    # (S1AP Source-ToTarget-TransparentContainer is an OCTET STRING in TS 36.413; in tshark s1ap dissector
    #  it tries to dissect it as SourceeNB-ToTargeteNB-TransparentContainer! Let's encode a REAL
    #  SourceeNB-ToTargeteNB-TransparentContainer via vasn-tracer-cli so tshark dissects it cleanly too!)
    print("[2/3] Encoding inner S1AP SourceeNB-ToTargeteNB-TransparentContainer...")
    lte_reconfig_val = build_lte_dldcch_reconfig()
    lte_reconfig_hex = _encode_via_tracer("lte-rrc", "uper", "DL-DCCH-Message", lte_reconfig_val)
    # Pad/build a valid SourceeNB-ToTargeteNB-TransparentContainer with real RRC bytes + E-RAB list + history
    s1ap_src_to_tgt_val = {
        "rRC-Container": lte_reconfig_hex,
        "e-RABInformationList": [
            {
                "id": 78,  # id-E-RABInformationListItem
                "criticality": "ignore",
                "value": {"e-RAB-ID": 5 + i, "dL-Forwarding": "dL-Forwarding-proposed"},
            }
            for i in range(6)
        ],
        "targetCell-ID": {
            "pLMNidentity": "64F000",
            "cell-ID": "0001001000110100010101101000",
        },
        "uE-HistoryInformation": [
            {
                "e-UTRAN-Cell": {
                    "global-Cell-ID": {
                        "pLMNidentity": "64F000",
                        "cell-ID": f"00010010001101000101{i:08b}",
                    },
                    "cellType": {"cell-Size": "large"},
                    "time-UE-StayedInCell": 120 + i * 30,
                }
            }
            for i in range(8)
        ],
    }
    s1ap_src_to_tgt_hex = _encode_via_tracer(
        "s1ap", "aper", "SourceeNB-ToTargeteNB-TransparentContainer", s1ap_src_to_tgt_val
    )
    print(f"      Inner SourceeNB-ToTargeteNB-TransparentContainer = {len(s1ap_src_to_tgt_hex)//2} bytes")

    specs: list[CorpusSpec] = [
        # --- S1AP (APER) ---
        CorpusSpec(
            "S1AP_35B", "s1ap_35b", "s1ap", "aper", "S1AP-PDU", "s1ap",
            "S1SetupRequest (3 IEs, 1B OpenType len)",
            fixed_hex="0011001F000003003B00080000F11000000190004000070000004000F1100089400140",
        ),
        CorpusSpec(
            "S1AP_55B", "s1ap_55b", "s1ap", "aper", "S1AP-PDU", "s1ap",
            "S1SetupRequest (4 IEs: eNBname + 2 PLMNs)",
            fixed_hex=(
                "00110033000004003B00080002F83900123450003C400D05007661736E2D654E422D3432"
                "0040000A00048D0802F83900F1100089400160"
            ),
        ),
        CorpusSpec(
            "S1AP_186B", "s1ap_186b", "s1ap", "aper", "S1AP-PDU", "s1ap",
            "S1SetupRequest (>=128B OpenType len, 78B eNBname, 8 SupportedTAs)",
            fixed_hex=(
                "00110080B5000004003B00080002F83900123450003C405026807661736E2D35672D6D65"
                "74726F2D636F72652D72616E2D656E622D736974652D776573742D3034322D736563746F"
                "722D616C7068612D636172726965722D62616E642D6E37382D63656C6C2D303100400049"
                "0704004802F83900F11004008802F83900F1110400C802F83900F11204010802F83900F1"
                "1304014802F83900F11404018802F83900F1150401C802F83900F11604020802F83900F1"
                "170089400160"
            ),
        ),
        CorpusSpec(
            "S1AP_INIT_UE", "s1ap_init_ue", "s1ap", "aper", "S1AP-PDU", "s1ap",
            "InitialUEMessage (48B NAS-PDU + TAI + CGI + S-TMSI + GUMMEI)",
            value=build_s1ap_init_ue(),
        ),
        CorpusSpec(
            "S1AP_INIT_CTX_SETUP", "s1ap_init_ctx_setup", "s1ap", "aper", "S1AP-PDU", "s1ap",
            "InitialContextSetupRequest (6 E-RABs w/ GBR/IPv4/IPv6/NAS + SecurityKey + UERadioCap)",
            value=build_s1ap_init_ctx_setup(),
        ),
        CorpusSpec(
            "S1AP_HANDOVER_REQ", "s1ap_handover_req", "s1ap", "aper", "S1AP-PDU", "s1ap",
            "HandoverRequest (8 E-RABs + real SourceeNB-ToTargeteNB-TransparentContainer + SecurityContext)",
            value=build_s1ap_handover_req(s1ap_src_to_tgt_hex),
        ),
        # --- LTE RRC (UPER) ---
        CorpusSpec(
            "LTE_UL_CCCH_6B", "lte_ulccch", "lte-rrc", "uper", "UL-CCCH-Message", "lte-rrc.ul.ccch",
            "LTE UL-CCCH RRCConnectionRequest (S-TMSI)",
            fixed_hex="412DEADBEEF6",
        ),
        CorpusSpec(
            "LTE_BCCH_SIB1", "lte_sib1", "lte-rrc", "uper", "BCCH-DL-SCH-Message", "lte-rrc.bcch.dl.sch",
            "LTE BCCH-DL-SCH SystemInformationBlockType1 (3 PLMNs, 4 SI schedules, TDD)",
            value=build_lte_bcch_sib1(),
        ),
        CorpusSpec(
            "LTE_ULDCCH_MEAS_RPT", "lte_meas_rpt", "lte-rrc", "uper", "UL-DCCH-Message", "lte-rrc.ul.dcch",
            "LTE UL-DCCH MeasurementReport (PCell + 16 E-UTRA neighbor cells)",
            value=build_lte_uldcch_meas_rpt(),
        ),
        CorpusSpec(
            "LTE_DLDCCH_RECONFIG", "lte_reconfig", "lte-rrc", "uper", "DL-DCCH-Message", "lte-rrc.dl.dcch",
            "LTE DL-DCCH RRCConnectionReconfiguration (4 MeasObj + 4 RptCfg + 8 MeasId + 2 SRB + 4 DRB + MAC + NAS)",
            fixed_hex=lte_reconfig_hex,
        ),
        CorpusSpec(
            "LTE_UE_CAP", "lte_ue_cap", "lte-rrc", "uper", "UE-EUTRA-Capability", "lte-rrc.ue_eutra_cap",
            "LTE UE-EUTRA-Capability (24 bands + 24x24 inter-freq gap matrix)",
            value=build_lte_ue_cap(),
        ),
        # --- NR RRC (UPER) ---
        CorpusSpec(
            "NR_UL_CCCH_6B", "nr_ulccch", "nr-rrc", "uper", "UL-CCCH-Message", "nr-rrc.ul.ccch",
            "NR UL-CCCH RRCSetupRequest (mo-Data)",
            fixed_hex="154AACCEF108",
        ),
        CorpusSpec(
            "NR_BCCH_SIB1", "nr_sib1", "nr-rrc", "uper", "BCCH-DL-SCH-Message", "nr-rrc.bcch.dl.sch",
            "NR BCCH-DL-SCH SIB1 (2 PLMN infos, ServingCellConfigCommonSIB, TDD, timers)",
            value=build_nr_bcch_sib1(),
        ),
        CorpusSpec(
            "NR_ULDCCH_MEAS_RPT", "nr_meas_rpt", "nr-rrc", "uper", "UL-DCCH-Message", "nr-rrc.ul.dcch",
            "NR UL-DCCH MeasurementReport (Serving + 12 NR neighbors x 4 SSB beams)",
            value=build_nr_uldcch_meas_rpt(),
        ),
        CorpusSpec(
            "NR_CELL_GROUP_CFG", "nr_cell_group", "nr-rrc", "uper", "CellGroupConfig", "nr-rrc.rrc_reconf",
            "NR CellGroupConfig (6 RLC bearers + MAC + PHY + SpCell w/ 2 BWPs/CORESETs + 2 SCells)",
            fixed_hex=nr_cell_group_hex,
        ),
        CorpusSpec(
            "NR_DLDCCH_RECONFIG", "nr_reconfig", "nr-rrc", "uper", "DL-DCCH-Message", "nr-rrc.dl.dcch",
            "NR DL-DCCH RRCReconfiguration (RadioBearerConfig + 4 MeasObjNR + nested CellGroupConfig + NAS)",
            value=build_nr_dldcch_reconfig(nr_cell_group_hex),
        ),
        CorpusSpec(
            "NR_UE_CAP", "nr_ue_cap", "nr-rrc", "uper", "UE-NR-Capability", "nr-rrc.ue_nr_cap",
            "NR UE-NR-Capability (24 BandNR + 16 BandCombos + Phy-ParametersCommon bitmaps + FeatureSets)",
            value=build_nr_ue_cap(),
        ),
    ]

    print(f"[3/3] Encoding, round-tripping, and TShark-verifying {len(specs)} 3GPP corpus vectors...")
    corpus_json: list[dict[str, Any]] = []
    rust_lines: list[str] = [
        "// @generated by `benches/corpus/build_and_verify_corpus.py`.",
        "// Every vector is bit-for-bit verified by `vasn-tracer-cli roundtrip` and Wireshark `tshark 4.2.2`.",
        "",
    ]

    for spec in specs:
        hex_str = spec.fixed_hex if spec.fixed_hex is not None else _encode_via_tracer(
            spec.protocol, spec.rule, spec.root_type, spec.value  # type: ignore[arg-type]
        )
        raw = bytes.fromhex(hex_str)
        _roundtrip_via_tracer(spec.protocol, spec.rule, spec.root_type, hex_str)
        # Note: NR CellGroupConfig is verified inside NR_DLDCCH_RECONFIG by nr-rrc.dl.dcch
        # (tshark has no top-level standalone dissector alias for CellGroupConfig in DLT_USER0,
        #  so we dissect it via nr-rrc.dl.dcch wrapper in NR_DLDCCH_RECONFIG).
        if spec.const_name == "NR_CELL_GROUP_CFG":
            n_fields = -1
            tshark_note = "verified inside NR_DLDCCH_RECONFIG (masterCellGroup)"
        else:
            n_fields = _verify_with_tshark(hex_str, spec.dissector, spec.const_name)
            tshark_note = f"tshark OK ({n_fields} fields, 0 errors)"

        print(f"  [PASS] {spec.const_name:<22s} | {spec.protocol:<7s} | {len(raw):4d} B | {tshark_note}")
        corpus_json.append(
            {
                "const_name": spec.const_name,
                "key": spec.key,
                "protocol": spec.protocol,
                "rule": spec.rule,
                "root_type": spec.root_type,
                "dissector": spec.dissector,
                "bytes": len(raw),
                "description": spec.description,
                "tshark_fields": n_fields,
                "hex": hex_str,
            }
        )

        rust_lines.append(f"/// {len(raw)}-byte {spec.protocol.upper()} `{spec.root_type}`: {spec.description}")
        rust_lines.append(f"const {spec.const_name}: [u8; {len(raw)}] = [")
        for off in range(0, len(raw), 16):
            chunk = ", ".join(f"0x{b:02x}" for b in raw[off : off + 16])
            rust_lines.append(f"    {chunk},")
        rust_lines.append("];")
        rust_lines.append("")

    (SCRIPT_DIR / "corpus_3gpp.json").write_text(json.dumps(corpus_json, indent=2) + "\n")
    (BENCHES_DIR / "corpus_data.rs").write_text("\n".join(rust_lines))
    print(f"\nWrote {SCRIPT_DIR / 'corpus_3gpp.json'} and {BENCHES_DIR / 'corpus_data.rs'} ({len(corpus_json)} vectors).")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
