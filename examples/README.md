# VASN ASN.1 Examples

Self-authored, zero-copyright ASN.1 protocol schemas and companion hex PDUs for demonstrating **VASN Studio**, `vasn-compiler-cli`, and `vasn-tracer-cli`:

| Directory | Rule | Root PDU | Contents |
| :--- | :--- | :--- | :--- |
| `s1ap-demo/` | **APER** | `S1AP-PDU` | Multi-module S1AP (`CLASS` / `WITH SYNTAX`, `ProtocolIE-Container`, `SimdSoaU16` IOC dispatch, `NasQuickMeta` `FixedBitWindow`, `TAI`, `EUTRAN-CGI`) + `sample.hex` + `hot.vasn-profile` |
| `nr-rrc-demo/` | **UPER** | `NR-DL-DCCH-Message` | 5G NR RRC UPER schema (`BatchConstrainedInt`, `UnalignedBitCopy`, nested `CHOICE`/`SEQUENCE`) + `sample.hex` + `hot.vasn-profile` |
| `lte-rrc-mini/` | **UPER** | `LTE-DL-DCCH-Message` | Compact LTE RRC UPER schema with extension markers, optional preamble bitmaps, and constrained bitstrings + `sample.hex` + `hot.vasn-profile` |

Open any folder (or individual `.asn` files) directly from **VASN Studio** via **File → Open ASN.1 Folder…** (`Ctrl+Shift+O`) or **File → Open ASN.1 File(s)…** (`Ctrl+O`).
