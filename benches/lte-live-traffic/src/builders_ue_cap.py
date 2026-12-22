"""Realistic 3GPP Rel-16/17 LTE + EN-DC UE Capability payload builders.

Generates authentic, spec-compliant VASN-JSON structures for:
  1. `UE-EUTRA-Capability` (TS 36.331 §6.3.6): Rel-8 root + deep `nonCriticalExtension` chain
     (`v920 -> v940 (lateNonCriticalExtension v9a0) -> v1020 -> v1060 -> v1090 -> v1130 ->
     v1170 -> v1180 -> v11a0 -> v1250 -> v1260 -> v1270 -> v1280 -> v1310 -> v1320 -> ...
     -> v1430 -> ... -> v1530`) with realistic CA `supportedBandCombination-r10`,
     `supportedBandCombinationAdd-r11`, `supportedBandCombinationReduced-r13`, and parallel
     version extensions matching Apple / Huawei / Xiaomi / Cat.4 live-network UE profiles.
  2. `UE-MRDC-Capability` (TS 38.331 §6.3.3) for `eutra-nr` EN-DC containers.
  3. `UE-NR-Capability` (TS 38.331 §6.3.3) for `nr` containers in 4G-anchor EN-DC.
  4. `UECapabilityInformation` (`UL-DCCH-Message`, TS 36.331 §6.2.2) wrapping RAT containers.
  5. Rel-16 `ULDedicatedMessageSegment-r16` (`UL-DCCH-Message`, TS 36.331 §5.6.3 / §6.2.2)
     splitting any `UECapabilityInformation` exceeding LTE's 8,188-byte PDCP SDU limit into
     standard segments (`segmentNumber-r16`, `notLastSegment` / `lastSegment`).
"""

from __future__ import annotations

from typing import Any

# LTE PDCP SDU hard upper bound (3GPP TS 36.323 §4.3.1 / TS 36.331 §5.6.3.3)
LTE_PDCP_MAX_SDU_BYTES = 8188
# Practical per-segment container size when splitting with Rel-16 ULDedicatedMessageSegment
LTE_R16_SEGMENT_CHUNK_BYTES = 7800


def _pick_ca_bands(bands_r8: list[int], combo_idx: int, max_cc: int) -> list[int]:
    """Deterministically build a realistic 2CC..max_cc unique band tuple from UE's LTE bands."""
    n = len(bands_r8)
    # Real live-network CA combos skew toward 2CC/3CC/4CC/5CC
    cc = 2 + (combo_idx % max(1, min(max_cc, n) - 1))
    chosen: list[int] = []
    # Anchor on common primary LTE bands (B1/B3/B7/B8/B38/B39/B40/B41)
    start = combo_idx % n
    step = 1 + ((combo_idx // n) % max(1, n - 1))
    cursor = start
    attempts = 0
    while len(chosen) < cc and attempts < n * 2:
        b = bands_r8[cursor % n]
        if b not in chosen:
            chosen.append(b)
        cursor += step
        attempts += 1
    return chosen


def build_ue_eutra_cap_late_ext_v9a0(profile: dict[str, Any]) -> dict[str, Any]:
    """Build inner `UE-EUTRA-Capability-v9a0-IEs` for `lateNonCriticalExtension`."""
    return {
        "featureGroupIndRel9Add-r9": "11101100100000000000000000000000",
        "fdd-Add-UE-EUTRA-Capabilities-r9": {
            "phyLayerParameters-r9": {
                "ue-TxAntennaSelectionSupported": True,
                "ue-SpecificRefSigsSupported": True,
            },
            "featureGroupIndicators-r9": "11111110110111001011100011100110",
            "featureGroupIndRel9Add-r9": "11101000000000000000000000000000",
        },
        "tdd-Add-UE-EUTRA-Capabilities-r9": {
            "phyLayerParameters-r9": {
                "ue-TxAntennaSelectionSupported": True,
                "ue-SpecificRefSigsSupported": True,
            },
            "featureGroupIndicators-r9": "11111110110111001011100011100110",
            "featureGroupIndRel9Add-r9": "11101000000000000000000000000000",
        },
    }


def build_ue_eutra_capability(
    profile: dict[str, Any],
    late_ext_v9a0_hex: str | None = None,
) -> dict[str, Any]:
    """Build a realistic Rel-12..Rel-16 `UE-EUTRA-Capability` matching `profile`."""
    all_bands: list[int] = profile["lte_bands"]
    # Rel-8 FreqBandIndicator is 1..64; bands > 64 (e.g. B66, B71) use 64 placeholder in r8 + v9e0 ext
    r8_bands = [b for b in all_bands if b <= 64][: profile["lte_bands_r8_limit"]]
    ext_bands = [b for b in all_bands if b > 64]
    # Include maxFBI=64 sentinel entries in r8 list if extended bands exist (TS 36.331 §6.3.6)
    r8_band_list_wire = list(r8_bands) + ([64] * len(ext_bands) if ext_bands else [])
    supported_bands = [{"bandEUTRA": b, "halfDuplex": False} for b in r8_band_list_wire]

    # Inter-frequency measurement gap matrix (N x N)
    n_bands = len(r8_band_list_wire)
    meas_band_list = []
    for i in range(n_bands):
        inter_freq = [{"interFreqNeedForGaps": (i != j)} for j in range(n_bands)]
        inter_rat = [{"interRAT-NeedForGaps": True} for _ in range(4)]
        meas_band_list.append(
            {
                "interFreqBandList": inter_freq,
                "interRAT-BandList": inter_rat,
            }
        )

    max_cc = int(profile["max_cc_per_combo"])
    n_r10 = int(profile["ca_combos_r10_count"])
    n_r11 = int(profile["ca_combos_add_r11_count"])
    n_r13 = int(profile["ca_combos_reduced_r13_count"])

    # Pre-generate deterministic band tuples for r10 / Add-r11 / Reduced-r13
    r10_tuples = [_pick_ca_bands(r8_bands, idx, max_cc) for idx in range(n_r10)]
    r11_tuples = [_pick_ca_bands(all_bands, idx + 37, max_cc) for idx in range(n_r11)]
    r13_tuples = [_pick_ca_bands(all_bands, idx + 113, max_cc) for idx in range(n_r13)]

    # --- Rel-10 supportedBandCombination-r10 ---
    bc_r10 = []
    for c_idx, btuple in enumerate(r10_tuples):
        entries = []
        for pos, b in enumerate(btuple):
            bp: dict[str, Any] = {
                "bandEUTRA-r10": b,
                "bandParametersDL-r10": [
                    {
                        "ca-BandwidthClassDL-r10": "c" if (pos == 0 and c_idx % 3 == 0) else "a",
                        "supportedMIMO-CapabilityDL-r10": "fourLayers" if (pos < 2 and max_cc >= 4) else "twoLayers",
                    }
                ],
            }
            if pos == 0 or (pos == 1 and c_idx % 4 == 0 and max_cc >= 4):
                bp["bandParametersUL-r10"] = [
                    {
                        "ca-BandwidthClassUL-r10": "a",
                        "supportedMIMO-CapabilityUL-r10": "twoLayers" if max_cc >= 5 else "twoLayers",
                    }
                ]
            entries.append(bp)
        bc_r10.append(entries)

    # --- Build nonCriticalExtension chain bottom-up (v1530 -> ... -> v920) ---
    v1530: dict[str, Any] | None = None
    if profile.get("include_v1530"):
        bc_v1530 = [
            {
                "bandParameterList-v1530": [
                    {
                        "dl-1024QAM-r15": "supported",
                        "ue-TxAntennaSelection-SRS-1T4R-r15": "supported",
                    }
                    for _ in btuple
                ]
            }
            for btuple in r10_tuples
        ]
        bc_add_v1530 = (
            [
                {
                    "bandParameterList-v1530": [
                        {"dl-1024QAM-r15": "supported"} for _ in btuple
                    ]
                }
                for btuple in r11_tuples
            ]
            if r11_tuples
            else None
        )
        bc_red_v1530 = (
            [
                {
                    "bandParameterList-v1530": [
                        {
                            "dl-1024QAM-r15": "supported",
                            "ue-TxAntennaSelection-SRS-2T4R-2Pairs-r15": "supported",
                        }
                        for _ in btuple
                    ]
                }
                for btuple in r13_tuples
            ]
            if r13_tuples
            else None
        )
        rf_v1530: dict[str, Any] = {"supportedBandCombination-v1530": bc_v1530}
        if bc_add_v1530:
            rf_v1530["supportedBandCombinationAdd-v1530"] = bc_add_v1530
        if bc_red_v1530:
            rf_v1530["supportedBandCombinationReduced-v1530"] = bc_red_v1530
        v1530 = {
            "rf-Parameters-v1530": rf_v1530,
            "extendedNumberOfDRBs-r15": "supported",
        }
        if profile.get("ue_category_dl_v1530") is not None:
            v1530["ue-CategoryDL-v1530"] = profile["ue_category_dl_v1530"]

    v1430: dict[str, Any] | None = None
    if profile.get("include_v1430"):
        bc_v1430 = [
            {
                "bandParameterList-v1430": [
                    {
                        "bandParametersDL-v1430": {
                            "parametersTM9-v1430": {"csi-ReportingNP-r14": "different"}
                        },
                        "ul-256QAM-r14": "supported",
                    }
                    for _ in btuple
                ]
            }
            for btuple in r10_tuples
        ]
        bc_add_v1430 = (
            [
                {
                    "bandParameterList-v1430": [
                        {"ul-256QAM-r14": "supported"} for _ in btuple
                    ]
                }
                for btuple in r11_tuples
            ]
            if r11_tuples
            else None
        )
        bc_red_v1430 = (
            [
                {
                    "bandParameterList-v1430": [
                        {
                            "bandParametersDL-v1430": {
                                "parametersTM9-v1430": {"csi-ReportingNP-r14": "different"}
                            },
                            "ul-256QAM-r14": "supported",
                        }
                        for _ in btuple
                    ]
                }
                for btuple in r13_tuples
            ]
            if r13_tuples
            else None
        )
        rf_v1430: dict[str, Any] = {"supportedBandCombination-v1430": bc_v1430}
        if bc_add_v1430:
            rf_v1430["supportedBandCombinationAdd-v1430"] = bc_add_v1430
        if bc_red_v1430:
            rf_v1430["supportedBandCombinationReduced-v1430"] = bc_red_v1430

        v1430 = {
            "phyLayerParameters-v1430": {},
            "rlc-Parameters-v1430": {},
            "rf-Parameters-v1430": rf_v1430,
            "otherParameters-v1430": {},
            "ce-Parameters-v1430": {},
            "mbms-Parameters-v1430": {},
            "sl-Parameters-v1430": {},
            "ue-BasedNetwPerfMeasParameters-v1430": {},
            "highSpeedEnhParameters-r14": {},
        }
        if v1530 is not None:
            v1430["nonCriticalExtension"] = {
                # v1440 -> v1450 -> v1460 -> v1510 -> v1520 -> v1530
                "lwa-Parameters-v1440": {},
                "mac-Parameters-v1440": {},
                "nonCriticalExtension": {
                    "otherParameters-v1450": {},
                    "ue-CategoryDL-v1450": 20,
                    "nonCriticalExtension": {
                        "ue-CategoryDL-v1460": 21,
                        "otherParameters-v1460": {},
                        "nonCriticalExtension": {
                            "irat-ParametersNR-r15": {
                                "en-DC-r15": "supported",
                                "eventB2-r15": "supported",
                            }
                            if profile.get("include_endc_mrdc")
                            else {},
                            "nonCriticalExtension": {
                                "measParameters-v1520": {},
                                "nonCriticalExtension": v1530,
                            },
                        },
                    },
                },
            }

    v1310: dict[str, Any] | None = None
    if r13_tuples or v1430 is not None:
        # Reduced BandCombinationParameters-r13 (the #1 byte-volume driver in Rel-13..16 LTE UEs!)
        bc_red_r13 = []
        # Compact inter-freq gap info per combo
        short_gap = [{"interFreqNeedForGaps": (k % 3 != 0)} for k in range(min(n_bands, 8))]
        for c_idx, btuple in enumerate(r13_tuples):
            b_params = []
            for pos, b in enumerate(btuple):
                bp13: dict[str, Any] = {
                    "bandEUTRA-r13": b,
                    "bandParametersDL-r13": {
                        "ca-BandwidthClassDL-r13": "c" if (pos == 0 and c_idx % 3 == 0) else "a",
                        "supportedMIMO-CapabilityDL-r13": "fourLayers" if pos < 2 else "twoLayers",
                        "fourLayerTM3-TM4-r13": "supported",
                        "intraBandContiguousCC-InfoList-r13": [
                            {
                                "fourLayerTM3-TM4-perCC-r12": "supported",
                                "supportedMIMO-CapabilityDL-r12": "fourLayers" if pos < 2 else "twoLayers",
                                "supportedCSI-Proc-r12": "n4",
                            }
                            for _ in range(2 if (pos == 0 and c_idx % 3 == 0) else 1)
                        ],
                    },
                    "supportedCSI-Proc-r13": "n4",
                }
                if pos == 0 or (pos == 1 and c_idx % 5 == 0):
                    bp13["bandParametersUL-r13"] = {
                        "ca-BandwidthClassUL-r10": "a",
                        "supportedMIMO-CapabilityUL-r10": "twoLayers",
                    }
                b_params.append(bp13)
            bc_red_r13.append(
                {
                    "differentFallbackSupported-r13": "true",
                    "bandParameterList-r13": b_params,
                    "supportedBandwidthCombinationSet-r13": "11100000",
                    "multipleTimingAdvance-r13": "supported",
                    "simultaneousRx-Tx-r13": "supported",
                    "bandInfoEUTRA-r13": {"interFreqBandList": short_gap},
                }
            )

        v1310 = {
            "ue-CategoryDL-v1310": "n17",
            "ue-CategoryUL-v1310": "n14",
            "pdcp-Parameters-v1310": {},
            "rlc-Parameters-v1310": {},
            "rf-Parameters-v1310": {
                "maximumCCsRetrieval-r13": "supported",
                "skipFallbackCombinations-r13": "supported",
                "reducedIntNonContComb-r13": "supported",
                "supportedBandCombinationReduced-r13": bc_red_r13,
            }
            if bc_red_r13
            else {},
            "interRAT-ParametersWLAN-r13": {},
            "wlan-IW-Parameters-v1310": {},
            "lwip-Parameters-r13": {},
        }
        if v1430 is not None:
            v1310["nonCriticalExtension"] = {
                # v1320 -> v1330 -> v1340 -> v1350 -> v1360 -> v1430
                "nonCriticalExtension": {
                    "ue-CategoryDL-v1330": 19,
                    "nonCriticalExtension": {
                        "ue-CategoryUL-v1340": 15,
                        "nonCriticalExtension": {
                            "ce-Parameters-v1350": {},
                            "nonCriticalExtension": {
                                "nonCriticalExtension": v1430,
                            },
                        },
                    },
                }
            }

    v1250: dict[str, Any] | None = None
    if profile.get("include_v1250") or v1310 is not None:
        rf_v1250: dict[str, Any] = {
            "supportedBandListEUTRA-v1250": [
                {"dl-256QAM-r12": "supported", "ul-64QAM-r12": "supported"}
                for _ in range(n_bands)
            ],
            "freqBandPriorityAdjustment-r12": "supported",
        }
        if r10_tuples:
            rf_v1250["supportedBandCombination-v1250"] = [
                {"dc-Support-r12": {"asynchronous-r12": "supported"}}
                for _ in r10_tuples
            ]
        v1250 = {
            "rf-Parameters-v1250": rf_v1250,
            "ue-CategoryDL-r12": profile["ue_category_dl_r12"],
            "ue-CategoryUL-r12": profile["ue_category_ul_r12"],
        }
        if profile.get("include_v1270") or v1310 is not None:
            rf_v1270: dict[str, Any] = {}
            if profile.get("include_v1270") and r10_tuples:
                rf_v1270["supportedBandCombination-v1270"] = [
                    {
                        "bandParameterList-v1270": [
                            {
                                "bandParametersDL-v1270": [
                                    {
                                        "intraBandContiguousCC-InfoList-r12": [
                                            {
                                                "fourLayerTM3-TM4-perCC-r12": "supported",
                                                "supportedMIMO-CapabilityDL-r12": "fourLayers",
                                                "supportedCSI-Proc-r12": "n4",
                                            }
                                        ]
                                    }
                                ]
                            }
                            for _ in btuple
                        ]
                    }
                    for btuple in r10_tuples
                ]
            v1260: dict[str, Any] = {
                "ue-CategoryDL-v1260": 16,
                "nonCriticalExtension": {
                    "rf-Parameters-v1270": rf_v1270,
                },
            }
            if v1310 is not None:
                v1260["nonCriticalExtension"]["nonCriticalExtension"] = {
                    "nonCriticalExtension": v1310
                }
            v1250["nonCriticalExtension"] = v1260

    v1130: dict[str, Any] | None = None
    if profile.get("include_v1130") or r11_tuples or v1250 is not None:
        bc_v1130 = [
            {
                "multipleTimingAdvance-r11": "supported",
                "simultaneousRx-Tx-r11": "supported",
                "bandParameterList-r11": [{"supportedCSI-Proc-r11": "n4"} for _ in btuple],
            }
            for btuple in r10_tuples
        ]
        v1180: dict[str, Any] = {}
        if r11_tuples:
            short_gap_r11 = [{"interFreqNeedForGaps": (k % 2 == 0)} for k in range(min(n_bands, 6))]
            bc_add_r11 = [
                {
                    "bandParameterList-r11": [
                        {
                            "bandEUTRA-r11": b,
                            "bandParametersDL-r11": [
                                {
                                    "ca-BandwidthClassDL-r10": "a",
                                    "supportedMIMO-CapabilityDL-r10": "fourLayers" if pos == 0 else "twoLayers",
                                }
                            ],
                            "supportedCSI-Proc-r11": "n4",
                        }
                        for pos, b in enumerate(btuple)
                    ],
                    "supportedBandwidthCombinationSet-r11": "11000000",
                    "multipleTimingAdvance-r11": "supported",
                    "simultaneousRx-Tx-r11": "supported",
                    "bandInfoEUTRA-r11": {"interFreqBandList": short_gap_r11},
                }
                for btuple in r11_tuples
            ]
            v1180["rf-Parameters-v1180"] = {
                "freqBandRetrieval-r11": "supported",
                "requestedBands-r11": all_bands[:16],
                "supportedBandCombinationAdd-r11": bc_add_r11,
            }
        if v1250 is not None:
            v1180["nonCriticalExtension"] = {
                "ue-Category-v11a0": 12,
                "nonCriticalExtension": v1250,
            }
        v1130 = {
            "pdcp-Parameters-v1130": {
                "pdcp-SN-Extension-r11": "supported",
                "supportRohcContextContinue-r11": "supported",
            },
            "rf-Parameters-v1130": {"supportedBandCombination-v1130": bc_v1130},
            "measParameters-v1130": {"rsrqMeasWideband-r11": "supported"},
            "interRAT-ParametersCDMA2000-v1130": {},
            "otherParameters-r11": {
                "inDeviceCoexInd-r11": "supported",
                "powerPrefInd-r11": "supported",
            },
        }
        if v1180:
            v1130["nonCriticalExtension"] = {
                "ue-Category-v1170": 10,
                "nonCriticalExtension": v1180,
            }

    v1020: dict[str, Any] = {
        "ue-Category-v1020": profile["ue_category_v1020"],
        "rf-Parameters-v1020": {"supportedBandCombination-r10": bc_r10},
        "featureGroupIndRel10-r10": "11111111111011001101100011000000",
    }
    # v1060 -> v1090 -> v1130
    v1060: dict[str, Any] = {
        "rf-Parameters-v1060": {
            "supportedBandCombinationExt-r10": [
                {"supportedBandwidthCombinationSet-r10": "11100000"} for _ in r10_tuples
            ]
        }
    }
    if profile.get("include_v1090") or v1130 is not None:
        v1090: dict[str, Any] = {}
        if profile.get("include_v1090"):
            v1090["rf-Parameters-v1090"] = {
                "supportedBandCombination-v1090": [
                    [{} for _ in btuple] for btuple in r10_tuples
                ]
            }
        if v1130 is not None:
            v1090["nonCriticalExtension"] = v1130
        v1060["nonCriticalExtension"] = v1090
    v1020["nonCriticalExtension"] = v1060

    v940: dict[str, Any] = {"nonCriticalExtension": v1020}
    if late_ext_v9a0_hex:
        v940["lateNonCriticalExtension"] = late_ext_v9a0_hex

    v920: dict[str, Any] = {
        "phyLayerParameters-v920": {
            "enhancedDualLayerFDD-r9": "supported",
            "enhancedDualLayerTDD-r9": "supported",
        },
        "interRAT-ParametersGERAN-v920": {"e-RedirectionGERAN-r9": "supported"},
        "csg-ProximityIndicationParameters-r9": {"intraFreqProximityIndication-r9": "supported"},
        "neighCellSI-AcquisitionParameters-r9": {"intraFreqSI-AcquisitionForHO-r9": "supported"},
        "son-Parameters-r9": {"rach-Report-r9": "supported"},
        "nonCriticalExtension": v940,
    }

    return {
        "accessStratumRelease": profile["access_stratum_release"],
        "ue-Category": profile["ue_category_r8"],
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
        "nonCriticalExtension": v920,
    }


def build_ue_mrdc_capability(profile: dict[str, Any]) -> dict[str, Any]:
    """Build a realistic 3GPP TS 38.331 `UE-MRDC-Capability` (`eutra-nr` EN-DC container)."""
    lte_bands = [b for b in profile["lte_bands"] if b <= 64][:16]
    nr_bands = [b for b in profile["nr_bands"] if b < 257] or [41, 78]
    combo_count = int(profile["endc_mrdc_combo_count"])

    band_combos = []
    for i in range(combo_count):
        e1 = lte_bands[i % len(lte_bands)]
        e2 = lte_bands[(i + 3) % len(lte_bands)]
        n1 = nr_bands[i % len(nr_bands)]
        band_list: list[dict[str, Any]] = [
            {"eutra": {"bandEUTRA": e1, "ca-BandwidthClassDL-EUTRA": "a", "ca-BandwidthClassUL-EUTRA": "a"}},
        ]
        if e2 != e1:
            band_list.append({"eutra": {"bandEUTRA": e2, "ca-BandwidthClassDL-EUTRA": "a"}})
        band_list.append(
            {"nr": {"bandNR": n1, "ca-BandwidthClassDL-NR": "a", "ca-BandwidthClassUL-NR": "a"}}
        )
        if i % 3 == 0 and len(nr_bands) > 1:
            n2 = nr_bands[(i + 1) % len(nr_bands)]
            if n2 != n1:
                band_list.append({"nr": {"bandNR": n2, "ca-BandwidthClassDL-NR": "a"}})
        band_combos.append(
            {
                "bandList": band_list,
                "featureSetCombination": i % 8,
                "mrdc-Parameters": {
                    "singleUL-Transmission": "supported",
                    "dynamicPowerSharingENDC": "supported",
                    "tdm-Pattern": "supported",
                    "ul-SharingEUTRA-NR": "both",
                    "ul-SwitchingTimeEUTRA-NR": "type1",
                    "simultaneousRxTxInterBandENDC": "supported",
                },
                "supportedBandwidthCombinationSet": "11000000",
            }
        )

    fs_combos = [
        [
            [
                {"eutra": {"downlinkSetEUTRA": 1 + (i % 4), "uplinkSetEUTRA": 1}},
                {"nr": {"downlinkSetNR": 1 + (i % 8), "uplinkSetNR": 1 + (i % 4)}},
            ]
        ]
        for i in range(8)
    ]

    return {
        "measAndMobParametersMRDC": {
            "measAndMobParametersMRDC-Common": {"independentGapConfig": "supported"},
            "measAndMobParametersMRDC-XDD-Diff": {
                "sftd-MeasPSCell": "supported",
                "sftd-MeasNR-Cell": "supported",
            },
            "measAndMobParametersMRDC-FRX-Diff": {"simultaneousRxDataSSB-DiffNumerology": "supported"},
        },
        "rf-ParametersMRDC": {
            "supportedBandCombinationList": band_combos,
            "appliedFreqBandListFilter": (
                [{"bandInformationEUTRA": {"bandEUTRA": b}} for b in lte_bands[:8]]
                + [{"bandInformationNR": {"bandNR": b}} for b in nr_bands[:6]]
            ),
        },
        "generalParametersMRDC": {
            "splitSRB-WithOneUL-Path": "supported",
            "splitDRB-withUL-Both-MCG-SCG": "supported",
            "srb3": "supported",
        },
        "featureSetCombinations": fs_combos,
    }


def build_ue_nr_capability(profile: dict[str, Any]) -> dict[str, Any]:
    """Build a realistic 3GPP TS 38.331 `UE-NR-Capability` (`nr` container for EN-DC)."""
    nr_bands = profile["nr_bands"] or [41, 78]
    combo_count = int(profile["nr_ca_combo_count"])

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

    band_combos = [
        {
            "bandList": [
                {"nr": {"bandNR": nr_bands[i % len(nr_bands)], "ca-BandwidthClassDL-NR": "a", "ca-BandwidthClassUL-NR": "a"}},
                {"nr": {"bandNR": nr_bands[(i + 1) % len(nr_bands)], "ca-BandwidthClassDL-NR": "a"}},
            ],
            "featureSetCombination": i % 8,
            "supportedBandwidthCombinationSet": "10000000",
        }
        for i in range(max(1, combo_count))
    ]

    fs_dl = [
        {
            "featureSetListPerDownlinkCC": [1 + (i % 6), 1 + ((i + 1) % 6)],
            "scalingFactor": "f0p8",
            "pdcch-MonitoringAnyOccasions": "withoutDCI-Gap",
            "ue-SpecificUL-DL-Assignment": "supported",
        }
        for i in range(8)
    ]
    fs_dl_cc = [
        {
            "supportedSubcarrierSpacingDL": "kHz30" if i < 4 else "kHz120",
            "supportedBandwidthDL": {"fr1": "mhz100"} if i < 4 else {"fr2": "mhz100"},
            "maxNumberMIMO-LayersPDSCH": "fourLayers" if i < 4 else "twoLayers",
            "supportedModulationOrderDL": "qam256",
        }
        for i in range(6)
    ]
    fs_ul = [
        {"featureSetListPerUplinkCC": [1 + (i % 6)], "scalingFactor": "f0p8"}
        for i in range(8)
    ]
    fs_ul_cc = [
        {
            "supportedSubcarrierSpacingUL": "kHz30" if i < 4 else "kHz120",
            "supportedBandwidthUL": {"fr1": "mhz100"} if i < 4 else {"fr2": "mhz100"},
            "supportedModulationOrderUL": "qam256",
        }
        for i in range(6)
    ]
    fs_combos = [
        [[{"nr": {"downlinkSetNR": 1 + (i % 8), "uplinkSetNR": 1 + (i % 8)}}]]
        for i in range(8)
    ]

    return {
        "accessStratumRelease": "rel16",
        "pdcp-Parameters": {
            "supportedROHC-Profiles": {
                "profile0x0000": True, "profile0x0001": True, "profile0x0002": True,
                "profile0x0003": False, "profile0x0004": True, "profile0x0006": False,
                "profile0x0101": False, "profile0x0102": False, "profile0x0103": False,
                "profile0x0104": False,
            },
            "maxNumberROHC-ContextSessions": "cs16",
            "outOfOrderDelivery": "supported",
            "shortSN": "supported",
        },
        "rlc-Parameters": {
            "am-WithShortSN": "supported",
            "um-WithShortSN": "supported",
            "um-WithLongSN": "supported",
        },
        "mac-Parameters": {
            "mac-ParametersCommon": {"lcp-Restriction": "supported", "recommendedBitRate": "supported"},
            "mac-ParametersXDD-Diff": {"longDRX-Cycle": "supported", "shortDRX-Cycle": "supported"},
        },
        "phy-Parameters": {
            "phy-ParametersCommon": {
                "csi-RS-CFRA-ForHO": "supported",
                "dynamicPRB-BundlingDL": "supported",
                "dynamicHARQ-ACK-Codebook": "supported",
                "semiStaticHARQ-ACK-Codebook": "supported",
                "pdsch-MappingTypeA": "supported",
                "pdsch-MappingTypeB": "supported",
                "downlinkSPS": "supported",
                "bwp-SwitchingDelay": "type1",
            },
            "phy-ParametersFRX-Diff": {
                "dynamicSFI": "supported",
                "supportedDMRS-TypeDL": "type1And2",
                "supportedDMRS-TypeUL": "type1And2",
                "pucch-F2-WithFH": "supported",
                "pucch-F3-WithFH": "supported",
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


def build_ue_cap_info_body(
    eutra_cap_hex: str,
    mrdc_cap_hex: str | None = None,
    nr_cap_hex: str | None = None,
    tx_id: int = 0,
) -> dict[str, Any]:
    """Build standalone LTE `UECapabilityInformation` (used directly inside `UERadioAccessCapabilityInformation`)."""
    containers: list[dict[str, Any]] = [
        {"rat-Type": "eutra", "ueCapabilityRAT-Container": eutra_cap_hex}
    ]
    if mrdc_cap_hex:
        containers.append({"rat-Type": "eutra-nr", "ueCapabilityRAT-Container": mrdc_cap_hex})
    if nr_cap_hex:
        containers.append({"rat-Type": "nr", "ueCapabilityRAT-Container": nr_cap_hex})
    return {
        "rrc-TransactionIdentifier": tx_id,
        "criticalExtensions": {
            "c1": {
                "ueCapabilityInformation-r8": {
                    "ue-CapabilityRAT-ContainerList": containers
                }
            }
        },
    }


def build_ue_cap_info_ul_dcch(
    eutra_cap_hex: str,
    mrdc_cap_hex: str | None = None,
    nr_cap_hex: str | None = None,
    tx_id: int = 0,
) -> dict[str, Any]:
    """Wrap encoded RAT containers into LTE `UL-DCCH-Message` (`UECapabilityInformation`)."""
    return {
        "message": {
            "c1": {
                "ueCapabilityInformation": build_ue_cap_info_body(
                    eutra_cap_hex, mrdc_cap_hex, nr_cap_hex, tx_id=tx_id
                )
            }
        }
    }


def build_ul_dedicated_message_segments_r16(
    full_ul_dcch_hex: str,
    chunk_bytes: int = LTE_R16_SEGMENT_CHUNK_BYTES,
) -> list[dict[str, Any]]:
    """Split an oversized (>8,188 B) `UL-DCCH-Message` into Rel-16 `ULDedicatedMessageSegment-r16` PDUs."""
    raw = bytes.fromhex(full_ul_dcch_hex)
    chunks = [raw[i : i + chunk_bytes] for i in range(0, len(raw), chunk_bytes)]
    segments: list[dict[str, Any]] = []
    for idx, ch in enumerate(chunks):
        is_last = idx == len(chunks) - 1
        segments.append(
            {
                "message": {
                    "messageClassExtension": {
                        "c2": {
                            "ulDedicatedMessageSegment-r16": {
                                "criticalExtensions": {
                                    "ulDedicatedMessageSegment-r16": {
                                        "segmentNumber-r16": idx,
                                        "rrc-MessageSegmentContainer-r16": ch.hex().upper(),
                                        "rrc-MessageSegmentType-r16": (
                                            "lastSegment" if is_last else "notLastSegment"
                                        ),
                                    }
                                }
                            }
                        }
                    }
                }
            }
        )
    return segments
