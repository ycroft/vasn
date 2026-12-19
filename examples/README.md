# 3GPP Signaling `.hex` Sample Payloads

This directory contains real, standards-compliant 3GPP APER and UPER signaling payloads verified against both `vasn-tracer-cli` (bit-exact round-trip) and **Wireshark `tshark 4.2.2`** (zero malformed packets or expert errors).

Built-in 3GPP Rel-17 (V17.5.0) ASN.1 protocol definitions are bundled with VASN Studio and automatically seeded into your user directory (`~/.vasn/protocols/builtin/` on Linux/macOS, `%USERPROFILE%\.vasn\protocols\builtin\` on Windows) on launch.

## Samples by Protocol

| Protocol | Rule | Sample File | Root Type | Description |
| --- | --- | --- | --- | --- |
| **S1AP** (TS 36.413) | APER | `s1ap/s1_setup_request.hex` | `S1AP-PDU` | S1SetupRequest (`Global-ENB-ID`, `SupportedTAs`, `DefaultPagingDRX`) |
| **S1AP** (TS 36.413) | APER | `s1ap/s1_setup_response.hex` | `S1AP-PDU` | S1SetupResponse (`MMEname`, `ServedGUMMEIs`, `RelativeMMECapacity`) |
| **S1AP** (TS 36.413) | APER | `s1ap/reset_request.hex` | `S1AP-PDU` | Reset (`s1-Interface = reset-all`, `Cause = om-intervention`) |
| **X2AP** (TS 36.423) | APER | `x2ap/reset_request.hex` | `X2AP-PDU` | ResetRequest (`Cause = hardware-failure`) |
| **X2AP** (TS 36.423) | APER | `x2ap/reset_response.hex` | `X2AP-PDU` | ResetResponse |
| **NGAP** (TS 38.413) | APER | `ngap/ng_setup_request.hex` | `NGAP-PDU` | NGSetupRequest (`GlobalGNB-ID`, `RANNodeName`, `SupportedTAList`, `DefaultPagingDRX`) |
| **NGAP** (TS 38.413) | APER | `ngap/ng_reset_request.hex` | `NGAP-PDU` | NGReset (`nG-Interface = reset-all`, `Cause = om-intervention`) |
| **XnAP** (TS 38.423) | APER | `xnap/xn_setup_request.hex` | `XnAP-PDU` | XnSetupRequest (`GlobalgNB-ID`, `TAISupport-List`, `AMF-Region-Information`) |
| **XnAP** (TS 38.423) | APER | `xnap/xn_reset_request.hex` | `XnAP-PDU` | ResetRequest (`fullReset`, `Cause = o-and-M-intervention`) |
| **LTE RRC** (TS 36.331) | UPER | `lte-rrc/ul_ccch_rrc_connection_request.hex` | `UL-CCCH-Message` | UL-CCCH `RRCConnectionRequest` (`s-TMSI`, `mo-Signalling`) |
| **LTE RRC** (TS 36.331) | UPER | `lte-rrc/bcch_bch_mib.hex` | `BCCH-BCH-Message` | BCCH-BCH `MasterInformationBlock` (`dl-Bandwidth = n100`, `SFN = 0x2A`) |
| **NR RRC** (TS 38.331) | UPER | `nr-rrc/ul_ccch_rrc_setup_request.hex` | `UL-CCCH-Message` | UL-CCCH `RRCSetupRequest` (`randomValue`, `mo-Data`) |
| **NR RRC** (TS 38.331) | UPER | `nr-rrc/bcch_bch_mib.hex` | `BCCH-BCH-Message` | BCCH-BCH `MIB` (`SFN = 0x15`, `scs30or120`, `notBarred`) |

## Using with VASN Studio

1. Open a built-in 3GPP protocol in a **Trace** tab (e.g., `S1AP`, `NGAP`, `NR RRC`).
2. Click **Open `.hex` File…** in the PDU Hex bar (defaults to `examples/` on first use) and select a `.hex` file above.
3. VASN Studio strips `#` comment headers automatically, loads the hex payload, and decodes it with full bit-level highlighting.

## Using with `vasn-tracer-cli`

```bash
vasn-tracer-cli decode \
  --schema vasn-desktop/src-tauri/resources/protocols/ngap \
  --rule aper \
  --type NGAP-PDU \
  --hex "$(grep -v '^#' examples/ngap/ng_setup_request.hex | tr -d ' \n')"
```
