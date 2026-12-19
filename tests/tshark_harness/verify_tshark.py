#!/usr/bin/env python3
"""Independent adversarial TShark (Wireshark) oracle harness for 3GPP ASN.1 PER.

Uses Python 3 standard library only (zero external dependencies) to wrap raw
3GPP APER / UPER payloads in a DLT_USER0 (147) libpcap file and dissect them
with `tshark -V -T json`.

Primary entry points for library consumers (e.g., Phase 3 differential tests):
  - write_pcap_user_dlt(path, payload_bytes, dlt=147)
  - dissect_with_tshark(payload_bytes, dissector_name, *, dlt=147)
  - assert_dissection_matches(result, expected_fields)

CLI usage:
  - Self-test (S1AP APER, LTE RRC UPER, NR RRC UPER + malformed detection):
      python3 tests/tshark_harness/verify_tshark.py
  - On-demand dissection of arbitrary hex payload:
      python3 tests/tshark_harness/verify_tshark.py --protocol s1ap --hex <HEX>
      python3 tests/tshark_harness/verify_tshark.py --protocol lte-rrc.ul.ccch --hex <HEX>
      python3 tests/tshark_harness/verify_tshark.py --protocol nr-rrc.ul.ccch --hex <HEX>
"""

from __future__ import annotations

import argparse
import json
import os
import shutil
import struct
import subprocess
import sys
import tempfile
from dataclasses import dataclass
from pathlib import Path
from typing import Any, Mapping, Sequence

# Standard libpcap constants (little-endian v2.4)
PCAP_MAGIC_LE = 0xA1B2C3D4
PCAP_VERSION_MAJOR = 2
PCAP_VERSION_MINOR = 4
DLT_USER0 = 147
DLT_USER15 = 162

# Verified TShark 4.2.2 dissector names usable directly via DLT_USER0 UAT
VERIFIED_DISSECTORS: dict[str, tuple[str, ...]] = {
    "s1ap": ("s1ap",),
    "ngap": ("ngap",),
    "xnap": ("xnap",),
    "x2ap": ("x2ap",),
    "lte-rrc": (
        "lte-rrc.ul.ccch",
        "lte-rrc.dl.ccch",
        "lte-rrc.ul.dcch",
        "lte-rrc.dl.dcch",
        "lte-rrc.bcch.bch",
        "lte-rrc.bcch.dl.sch",
        "lte-rrc.pcch",
        "lte-rrc.mcch",
        "lte-rrc.rrc_conn_reconf",
        "lte-rrc.rrc_conn_reconf_compl",
        "lte-rrc.ue_eutra_cap",
    ),
    "nr-rrc": (
        "nr-rrc.ul.ccch",
        "nr-rrc.ul.ccch1",
        "nr-rrc.dl.ccch",
        "nr-rrc.ul.dcch",
        "nr-rrc.dl.dcch",
        "nr-rrc.bcch.bch",
        "nr-rrc.bcch.dl.sch",
        "nr-rrc.pcch",
        "nr-rrc.mcch",
        "nr-rrc.rrc_reconf",
        "nr-rrc.rrc_reconf_compl",
        "nr-rrc.ue_nr_cap",
    ),
}


class TSharkDissectionError(RuntimeError):
    """Raised when tshark execution or dissection validation fails."""


@dataclass(frozen=True)
class GoldenVector:
    """Verified 3GPP APER/UPER golden byte vector and expected decoded fields."""

    name: str
    encoding: str
    standard: str
    dissector: str
    payload_hex: str
    expected_fields: Mapping[str, str | Sequence[str]]


# Real, standards-compliant 3GPP APER and UPER golden byte vectors.
GOLDEN_VECTORS: tuple[GoldenVector, ...] = (
    GoldenVector(
        name="S1AP S1SetupRequest",
        encoding="APER",
        standard="3GPP TS 36.413",
        dissector="s1ap",
        # S1AP-PDU: initiatingMessage(0), procedureCode=17(id-S1Setup),
        # criticality=reject(0), open-type len=31:
        #   protocolIEs count=3:
        #     IE0: id=59(id-Global-ENB-ID), reject(0), len=8:
        #          pLMNidentity=00:f1:10 (MCC=001, MNC=01),
        #          macroENB-ID=0x00019 (20-bit -> 00:01:90)
        #     IE1: id=64(id-SupportedTAs), reject(0), len=7:
        #          1 item: tAC=0x0001 (1), broadcastPLMNs=[00:f1:10]
        #     IE2: id=137(id-DefaultPagingDRX), ignore(1), len=1:
        #          PagingDRX=v128(2)
        payload_hex=(
            "0011001f"
            "000003"
            "003b00080000f11000000190"
            "004000070000004000f110"
            "0089400140"
        ),
        expected_fields={
            "s1ap.S1AP_PDU": "0",
            "s1ap.procedureCode": "17",
            "s1ap.criticality": ["0", "0", "0", "1"],
            "s1ap.protocolIEs": "3",
            "s1ap.id": ["59", "64", "137"],
            "s1ap.pLMNidentity": "00:f1:10",
            "e212.mcc": ["001", "001"],
            "e212.mnc": ["01", "01"],
            "s1ap.macroENB_ID": "00:01:90",
            "s1ap.tAC": "1",
            "s1ap.PLMNidentity": "00:f1:10",
            "s1ap.PagingDRX": "2",
        },
    ),
    GoldenVector(
        name="LTE RRC UL-CCCH RRCConnectionRequest",
        encoding="UPER",
        standard="3GPP TS 36.331",
        dissector="lte-rrc.ul.ccch",
        # UL-CCCH-Message (48 bits = 6 bytes):
        #   message=c1(0), c1=rrcConnectionRequest(1),
        #   criticalExtensions=rrcConnectionRequest-r8(0),
        #   ue-Identity=s-TMSI(0): mmec=0x12, m-TMSI=0xdeadbeef,
        #   establishmentCause=mo-Signalling(3), spare=0
        payload_hex="412deadbeef6",
        expected_fields={
            "lte-rrc.uL_CCCH_Message.message": "0",
            "lte-rrc.c1": "1",
            "lte-rrc.criticalExtensions": "0",
            "lte-rrc.ue_Identity": "0",
            "lte-rrc.mmec": "12",
            "lte-rrc.m_TMSI": "de:ad:be:ef",
            "lte-rrc.establishmentCause": "3",
            "lte-rrc.spare": "00",
        },
    ),
    GoldenVector(
        name="NR RRC UL-CCCH RRCSetupRequest",
        encoding="UPER",
        standard="3GPP TS 38.331",
        dissector="nr-rrc.ul.ccch",
        # UL-CCCH-Message (48 bits = 6 bytes):
        #   message=c1(0), c1=rrcSetupRequest(00),
        #   ue-Identity=randomValue(1): 39-bit 0x2a55667788 (left-aligned -> 54:aa:cc:ef:10),
        #   establishmentCause=mo-Data(4), spare=0
        payload_hex="154aaccef108",
        expected_fields={
            "nr-rrc.message": "0",
            "nr-rrc.c1": "0",
            "nr-rrc.ue_Identity": "1",
            "nr-rrc.randomValue": "54:aa:cc:ef:10",
            "nr-rrc.establishmentCause": "4",
            "nr-rrc.spare": "00",
        },
    ),
)

# Negative adversarial sanity check: truncated S1AP message must be flagged malformed.
NEGATIVE_TRUNCATED_S1AP_HEX = "0011001f000003"


def parse_hex_payload(hex_str: str) -> bytes:
    """Parse a hex string (allowing whitespace, colons, or leading 0x) into bytes."""
    cleaned = "".join(hex_str.split()).replace(":", "")
    if cleaned.lower().startswith("0x"):
        cleaned = cleaned[2:]
    if not cleaned:
        raise ValueError("Hex payload must not be empty")
    try:
        return bytes.fromhex(cleaned)
    except ValueError as exc:
        raise ValueError(f"Invalid hex payload {hex_str!r}: {exc}") from exc


def write_pcap_user_dlt(
    path: str | os.PathLike[str],
    payload_bytes: bytes | bytearray,
    dlt: int = DLT_USER0,
) -> Path:
    """Write a standard libpcap file with DLT_USER0 (147) and one packet record.

    Args:
        path: Destination file path for the generated `.pcap`.
        payload_bytes: Raw protocol bytes to encapsulate as packet 1.
        dlt: Link-layer header type (default 147 = DLT_USER0; supports 147..162).

    Returns:
        Path to the written PCAP file.
    """
    if not (DLT_USER0 <= dlt <= DLT_USER15):
        raise ValueError(f"dlt must be in DLT_USER0..DLT_USER15 ({DLT_USER0}..{DLT_USER15}), got {dlt}")
    raw = bytes(payload_bytes)
    if not raw:
        raise ValueError("payload_bytes must not be empty")

    snaplen = max(65535, len(raw))
    global_header = struct.pack(
        "<IHHiIII",
        PCAP_MAGIC_LE,
        PCAP_VERSION_MAJOR,
        PCAP_VERSION_MINOR,
        0,  # thiszone
        0,  # sigfigs
        snaplen,
        dlt,
    )
    packet_header = struct.pack(
        "<IIII",
        0,  # ts_sec
        0,  # ts_usec
        len(raw),  # incl_len
        len(raw),  # orig_len
    )

    out_path = Path(path)
    out_path.write_bytes(global_header + packet_header + raw)
    return out_path


def _lossless_collect_fields_and_errors(
    raw_json: str,
) -> tuple[dict[str, list[str]], list[dict[str, Any]]]:
    """Scan TShark JSON losslessly using object_pairs_hook so duplicate keys are never lost.

    Wireshark's `-T json` frequently emits duplicate object keys (e.g. repeated
    `per.extension_bit`, repeated `_ws.expert`, or multiple IEs). Standard
    `json.loads` drops earlier keys; this parser walks the raw `(key, value)` pair
    lists to collect every field value and every `_ws.malformed` / `_ws.expert` node.
    """
    fields: dict[str, list[str]] = {}
    errors: list[dict[str, Any]] = []

    def pairs_hook(pairs: list[tuple[str, Any]]) -> list[tuple[str, Any]]:
        return pairs

    parsed = json.loads(raw_json, object_pairs_hook=pairs_hook)

    def to_plain(node: Any) -> Any:
        if isinstance(node, list):
            if node and all(isinstance(item, tuple) and len(item) == 2 for item in node):
                out: dict[str, Any] = {}
                for k, v in node:
                    pv = to_plain(v)
                    if k in out:
                        if not isinstance(out[k], list):
                            out[k] = [out[k]]
                        out[k].append(pv)
                    else:
                        out[k] = pv
                return out
            return [to_plain(item) for item in node]
        return node

    def walk(node: Any, path: tuple[str, ...]) -> None:
        if isinstance(node, list):
            if node and all(isinstance(item, tuple) and len(item) == 2 for item in node):
                for key, val in node:
                    cur_path = path + (key,)
                    if key == "_ws.malformed" or key.startswith("_ws.malformed."):
                        errors.append(
                            {
                                "kind": "_ws.malformed",
                                "path": "/".join(cur_path),
                                "detail": to_plain(val),
                            }
                        )
                    elif key == "_ws.expert":
                        errors.append(
                            {
                                "kind": "_ws.expert",
                                "path": "/".join(cur_path),
                                "detail": to_plain(val),
                            }
                        )
                    if isinstance(val, (str, int, float, bool)):
                        fields.setdefault(key, []).append(str(val))
                    else:
                        walk(val, cur_path)
            else:
                for idx, item in enumerate(node):
                    walk(item, path + (f"[{idx}]",))

    walk(parsed, ())
    return fields, errors


def dissect_with_tshark(
    payload_bytes: bytes | bytearray,
    dissector_name: str,
    *,
    dlt: int = DLT_USER0,
    tshark_bin: str = "tshark",
    timeout_s: float = 15.0,
) -> dict[str, Any]:
    """Dissect raw bytes with TShark via a temporary DLT_USER0 PCAP.

    Runs:
      tshark -r <tmp.pcap> -o 'uat:user_dlts:"User 0 (DLT=147)","<dissector>","0","","0",""' -V -T json

    Temporary files are always created in an isolated TemporaryDirectory and removed
    before returning.

    Returns a dictionary containing:
      - dissector: str
      - dlt: int
      - payload_hex: str
      - payload_len: int
      - layers: dict (first packet's `_source.layers` from `tshark -V -T json`)
      - fields: dict[str, list[str]] (lossless leaf field values across the tree)
      - errors: list[dict] (all `_ws.malformed` and `_ws.expert` entries found)
      - ok: bool (True iff zero errors and at least one protocol layer decoded)
    """
    if not dissector_name or not dissector_name.strip():
        raise ValueError("dissector_name must be a non-empty string")
    if '"' in dissector_name or "\\" in dissector_name:
        raise ValueError(f"Invalid dissector_name: {dissector_name!r}")

    resolved_bin = shutil.which(tshark_bin)
    if resolved_bin is None:
        raise TSharkDissectionError(f"tshark binary not found on PATH: {tshark_bin!r}")

    raw = bytes(payload_bytes)
    user_idx = dlt - DLT_USER0
    uat_arg = (
        f'uat:user_dlts:"User {user_idx} (DLT={dlt})","{dissector_name}","0","","0",""'
    )

    with tempfile.TemporaryDirectory(prefix="vasn_tshark_") as tmpdir:
        pcap_path = write_pcap_user_dlt(Path(tmpdir) / "packet.pcap", raw, dlt=dlt)
        cmd = [
            resolved_bin,
            "-r",
            str(pcap_path),
            "-o",
            uat_arg,
            "-V",
            "-T",
            "json",
        ]
        try:
            proc = subprocess.run(
                cmd,
                capture_output=True,
                text=True,
                timeout=timeout_s,
                check=False,
            )
        except subprocess.TimeoutExpired as exc:
            raise TSharkDissectionError(
                f"tshark timed out after {timeout_s}s for dissector {dissector_name!r}"
            ) from exc

    if proc.returncode != 0:
        raise TSharkDissectionError(
            f"tshark exited with code {proc.returncode} for dissector {dissector_name!r}: "
            f"{proc.stderr.strip()}"
        )

    if not proc.stdout.strip():
        raise TSharkDissectionError(
            f"tshark returned empty JSON output for dissector {dissector_name!r}; "
            f"stderr={proc.stderr.strip()!r}"
        )

    packets = json.loads(proc.stdout)
    if not isinstance(packets, list) or not packets:
        raise TSharkDissectionError(
            f"tshark returned no packets for dissector {dissector_name!r}"
        )

    layers = packets[0].get("_source", {}).get("layers", {})
    fields, errors = _lossless_collect_fields_and_errors(proc.stdout)
    protocol_layers = [k for k in layers.keys() if k not in ("frame", "user_dlt")]

    return {
        "dissector": dissector_name,
        "dlt": dlt,
        "payload_hex": raw.hex(),
        "payload_len": len(raw),
        "layers": layers,
        "fields": fields,
        "errors": errors,
        "ok": len(errors) == 0 and len(protocol_layers) > 0,
    }


def assert_dissection_matches(
    result: Mapping[str, Any],
    expected_fields: Mapping[str, str | Sequence[str]],
) -> None:
    """Assert zero malformed/expert errors and exact matches for all expected ASN.1 fields."""
    errors = result.get("errors", [])
    if errors:
        raise AssertionError(
            f"TShark reported {len(errors)} error/expert entries for "
            f"{result.get('dissector')}: {json.dumps(errors, indent=2)}"
        )
    if not result.get("ok"):
        raise AssertionError(
            f"TShark did not dissect any protocol layer for {result.get('dissector')}"
        )

    actual_fields: Mapping[str, list[str]] = result["fields"]
    mismatches: list[str] = []
    for field_name, expected in expected_fields.items():
        expected_list = [expected] if isinstance(expected, str) else list(expected)
        actual_list = actual_fields.get(field_name)
        if actual_list != expected_list:
            mismatches.append(
                f"  {field_name}: expected {expected_list!r}, got {actual_list!r}"
            )
    if mismatches:
        raise AssertionError(
            f"Dissected field mismatches for {result.get('dissector')}:\n"
            + "\n".join(mismatches)
        )


def run_self_test(*, verbose_json: bool = False) -> int:
    """Run self-test across S1AP, LTE RRC, NR RRC golden vectors + malformed check."""
    print("Running TShark adversarial oracle self-test (DLT_USER0=147)...")

    for vec in GOLDEN_VECTORS:
        payload = parse_hex_payload(vec.payload_hex)
        result = dissect_with_tshark(payload, vec.dissector)
        assert_dissection_matches(result, vec.expected_fields)

        print(
            f"[PASS] {vec.name} ({vec.encoding}, {vec.standard}) "
            f"| dissector={vec.dissector} | {len(payload)} bytes | errors=0"
        )
        for field_name in vec.expected_fields:
            vals = result["fields"][field_name]
            rendered = vals[0] if len(vals) == 1 else vals
            print(f"       {field_name} = {rendered}")
        if verbose_json:
            proto_layers = {
                k: v for k, v in result["layers"].items() if k not in ("frame", "user_dlt")
            }
            print(json.dumps(proto_layers, indent=2))

    # Adversarial negative sanity check: confirm malformed packets ARE caught.
    bad_payload = parse_hex_payload(NEGATIVE_TRUNCATED_S1AP_HEX)
    bad_result = dissect_with_tshark(bad_payload, "s1ap")
    error_kinds = {err["kind"] for err in bad_result["errors"]}
    if bad_result["ok"] or "_ws.malformed" not in error_kinds or "_ws.expert" not in error_kinds:
        raise AssertionError(
            "Negative malformed detection failed: truncated S1AP was not flagged with "
            f"_ws.malformed and _ws.expert (got ok={bad_result['ok']}, kinds={error_kinds})"
        )
    print(
        f"[PASS] Negative malformed sanity check (truncated S1AP, {len(bad_payload)} bytes) "
        f"| ok=False | detected={sorted(error_kinds)} ({len(bad_result['errors'])} entries)"
    )

    print("All TShark oracle self-tests passed.")
    return 0


def build_arg_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        description=(
            "TShark 3GPP ASN.1 PER adversarial verification harness "
            "(S1AP APER, LTE RRC UPER, NR RRC UPER)."
        )
    )
    parser.add_argument(
        "--protocol",
        "--dissector",
        dest="protocol",
        help=(
            "TShark dissector name for DLT_USER0 (e.g. s1ap, lte-rrc.ul.ccch, "
            "nr-rrc.ul.ccch). Requires --hex."
        ),
    )
    parser.add_argument(
        "--hex",
        dest="hex_payload",
        help="Hex-encoded payload bytes to dissect with --protocol.",
    )
    parser.add_argument(
        "--dlt",
        type=int,
        default=DLT_USER0,
        help=f"User DLT number in {DLT_USER0}..{DLT_USER15} (default: {DLT_USER0}).",
    )
    parser.add_argument(
        "--json",
        action="store_true",
        help="Print full JSON dissection output.",
    )
    parser.add_argument(
        "--list-dissectors",
        action="store_true",
        help="Print verified 3GPP TShark dissector names and exit.",
    )
    return parser


def main(argv: Sequence[str] | None = None) -> int:
    parser = build_arg_parser()
    args = parser.parse_args(argv)

    if args.list_dissectors:
        for group, names in VERIFIED_DISSECTORS.items():
            print(f"{group}:")
            for name in names:
                print(f"  - {name}")
        return 0

    if args.protocol is None and args.hex_payload is None:
        try:
            return run_self_test(verbose_json=args.json)
        except (AssertionError, TSharkDissectionError, ValueError) as exc:
            print(f"[FAIL] {exc}", file=sys.stderr)
            return 1

    if not args.protocol or not args.hex_payload:
        parser.error("--protocol and --hex must be provided together")

    try:
        payload = parse_hex_payload(args.hex_payload)
        result = dissect_with_tshark(payload, args.protocol, dlt=args.dlt)
    except (TSharkDissectionError, ValueError) as exc:
        print(f"[ERROR] {exc}", file=sys.stderr)
        return 1

    if args.json:
        print(json.dumps(result, indent=2))
    else:
        status = "OK" if result["ok"] else "MALFORMED"
        print(
            f"[{status}] dissector={result['dissector']} "
            f"bytes={result['payload_len']} errors={len(result['errors'])}"
        )
        proto_layers = {
            k: v for k, v in result["layers"].items() if k not in ("frame", "user_dlt")
        }
        print(json.dumps(proto_layers, indent=2))
        if result["errors"]:
            print("Errors:", json.dumps(result["errors"], indent=2), file=sys.stderr)

    return 0 if result["ok"] else 1


if __name__ == "__main__":
    sys.exit(main())
