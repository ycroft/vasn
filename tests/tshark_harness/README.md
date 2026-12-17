# TShark Adversarial Harness (`tests/tshark_harness`)

Independent Wireshark / `tshark` oracle harness for validating `vasn`-generated 3GPP ASN.1 **APER** and **UPER** wire encodings against `tshark` 4.2.2 dissectors.

- **Zero external Python dependencies** (Python 3 standard library only).
- **Direct `DLT_USER0` (`147`) encapsulation** via `-o 'uat:user_dlts:"User 0 (DLT=147)","<dissector>","0","","0",""'` — no synthetic IP/SCTP/RLC/MAC framing required.
- **Zero repo pollution**: temporary `.pcap` files are always written inside `tempfile.TemporaryDirectory()` and removed immediately after `tshark` exits.
- **Lossless JSON scanning**: parses `tshark -V -T json` with a custom `object_pairs_hook` so Wireshark's duplicate JSON keys (e.g., multiple IEs, repeated `per.*` or `_ws.expert` entries) are never silently dropped.

---

## Verified TShark 4.2.2 Dissector Names

Discovered via `tshark -G dissectors` and verified with `DLT_USER0` (`147`):

| Protocol | Encoding | 3GPP Spec | Verified Dissector Names |
| :--- | :--- | :--- | :--- |
| **S1AP** | APER | TS 36.413 | `s1ap` |
| **LTE RRC** | UPER | TS 36.331 | `lte-rrc.ul.ccch`, `lte-rrc.dl.ccch`, `lte-rrc.ul.dcch`, `lte-rrc.dl.dcch`, `lte-rrc.bcch.bch`, `lte-rrc.bcch.dl.sch`, `lte-rrc.pcch`, `lte-rrc.mcch`, `lte-rrc.rrc_conn_reconf`, `lte-rrc.rrc_conn_reconf_compl`, `lte-rrc.ue_eutra_cap` |
| **NR RRC** | UPER | TS 38.331 | `nr-rrc.ul.ccch`, `nr-rrc.ul.ccch1`, `nr-rrc.dl.ccch`, `nr-rrc.ul.dcch`, `nr-rrc.dl.dcch`, `nr-rrc.bcch.bch`, `nr-rrc.bcch.dl.sch`, `nr-rrc.pcch`, `nr-rrc.mcch`, `nr-rrc.rrc_reconf`, `nr-rrc.rrc_reconf_compl`, `nr-rrc.ue_nr_cap` |

> **Note:** In Wireshark 4.2.2, LTE RRC's top-level protocol filter name is `lte_rrc` (underscore), while its registered sub-dissectors use hyphens (`lte-rrc.ul.ccch`, etc.; underscore aliases like `lte_rrc.ul_ccch` are also registered). Both `lte-rrc.*` and `nr-rrc.*` sub-dissectors work directly in `user_dlts`.

---

## CLI Usage

### 1. Run Built-In Self-Test (All 3 Protocols + Negative Malformed Check)

```bash
python3 tests/tshark_harness/verify_tshark.py
```

Verifies:
1. **S1AP (APER)**: `S1SetupRequest` (`s1ap`, 35 bytes) — checks `procedureCode=17`, `criticality`, `Global-ENB-ID` (`PLMN 001-01`, `macroENB-ID`), `SupportedTAs` (`TAC=1`), `DefaultPagingDRX=v128`, zero errors.
2. **LTE RRC (UPER)**: `UL-CCCH-Message / RRCConnectionRequest` (`lte-rrc.ul.ccch`, 6 bytes) — checks `s-TMSI` (`mmec=12`, `m-TMSI=de:ad:be:ef`), `establishmentCause=mo-Signalling(3)`, zero errors.
3. **NR RRC (UPER)**: `UL-CCCH-Message / RRCSetupRequest` (`nr-rrc.ul.ccch`, 6 bytes) — checks `randomValue=54:aa:cc:ef:10`, `establishmentCause=mo-Data(4)`, zero errors.
4. **Negative sanity check**: truncated S1AP payload (`0011001f000003`) — confirms both `_ws.malformed` and `_ws.expert` are caught and `ok` is `False`.

Add `--json` to also print the dissected protocol JSON trees.

### 2. Dissect Arbitrary Hex Payloads On Demand

```bash
# S1AP APER
python3 tests/tshark_harness/verify_tshark.py \
  --protocol s1ap \
  --hex 0011001f000003003b00080000f11000000190004000070000004000f1100089400140

# LTE RRC UPER (UL-CCCH)
python3 tests/tshark_harness/verify_tshark.py \
  --protocol lte-rrc.ul.ccch \
  --hex 412deadbeef6

# NR RRC UPER (UL-CCCH)
python3 tests/tshark_harness/verify_tshark.py \
  --protocol nr-rrc.ul.ccch \
  --hex 154aaccef108

# List verified dissectors
python3 tests/tshark_harness/verify_tshark.py --list-dissectors
```

Exits `0` if `tshark` dissects the payload with zero `_ws.malformed` / `_ws.expert` errors, or `1` otherwise.

---

## Phase 3 Differential Testing Integration

Phase 3 adversarial tests can invoke this harness in either of two ways:

1. **Direct Python import** (for Python test runners or fuzz/corpus scripts):
   ```python
   from tests.tshark_harness.verify_tshark import (
       assert_dissection_matches,
       dissect_with_tshark,
       write_pcap_user_dlt,
   )

   encoded_bytes = run_vasn_encoder(...)
   result = dissect_with_tshark(encoded_bytes, "s1ap")
   assert_dissection_matches(result, {
       "s1ap.procedureCode": "17",
       "s1ap.tAC": "1",
   })
   ```
2. **Subprocess CLI from Rust `#[test]` integration tests**:
   - Encode a generated Rust struct via `vasn` into raw APER/UPER bytes.
   - Invoke `python3 tests/tshark_harness/verify_tshark.py --protocol <dissector> --hex <hex> --json`.
   - Assert exit status `0`, `result["ok"] == true`, `result["errors"] == []`, and exact field equality between the Rust struct fields and `result["fields"]`.
   - For decode verification, feed golden / `tshark`-verified hex vectors into `vasn`'s generated decoder and verify round-trip byte-for-byte identity (`encode(decode(bytes)) == bytes`).

> **Adversarial Caveat (Trailing Bytes in RRC):** Under `DLT_USER0`, Wireshark's `lte-rrc.*` and `nr-rrc.*` dissectors do not emit `_ws.malformed` if extra trailing garbage bytes follow a complete UPER PDU (though PDML `<field size="...">` reports the exact consumed byte count). Phase 3 differential tests should therefore pair `dissect_with_tshark()` with `vasn`'s own round-trip length check (`encode(decode(b)) == b` and zero unconsumed trailing bits/bytes) so over-long encodings cannot slip past.
