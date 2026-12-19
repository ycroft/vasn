# Built-in 3GPP ASN.1 Protocol Specifications

The `.asn` specification modules in this directory are extracted from official 3GPP Release 17 (V17.5.0, June 2023) Technical Specifications:

| Protocol ID | Display Name | 3GPP Spec | Encoding | Default Root |
| --- | --- | --- | --- | --- |
| `s1ap` | S1AP (4G LTE S1) | TS 36.413 V17.5.0 | APER | `S1AP-PDU` |
| `x2ap` | X2AP (4G LTE X2) | TS 36.423 V17.5.0 | APER | `X2AP-PDU` |
| `ngap` | NGAP (5G NR N2) | TS 38.413 V17.5.0 | APER | `NGAP-PDU` |
| `xnap` | XnAP (5G NR Xn) | TS 38.423 V17.5.0 | APER | `XnAP-PDU` |
| `lte-rrc` | LTE RRC (E-UTRA) | TS 36.331 V17.5.0 | UPER | `UL-CCCH-Message` |
| `nr-rrc` | NR RRC (5G NR) | TS 38.331 V17.5.0 | UPER | `UL-CCCH-Message` |

3GPP specifications are the property of the 3rd Generation Partnership Project (3GPP) Organizational Partners (ARIB, ATIS, CCSA, ETSI, TSDSI, TTA, TTC) and are distributed here for standards-compliant protocol analysis and interoperability testing.

At startup, VASN Studio seeds these bundled protocols into the user data directory (`~/.vasn/protocols/builtin/` on Linux/macOS, `%USERPROFILE%\.vasn\protocols\builtin\` on Windows) without overwriting user-added protocols under `custom/`.
