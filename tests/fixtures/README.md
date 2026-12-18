# `vasn` ASN.1 Regression Fixtures

All `.asn` files under `tests/fixtures/` are **100% self-authored, zero-copyright** regression fixtures designed to exercise ITU-T X.680–X.683 (02/2021) compiler frontend, semantic resolver, IR lowering, and PER/APER/UPER codec paths without redistributing copyrighted 3GPP or ITU-T specifications.

## Fixture Inventory

### Positive Fixtures

| Path | Standards Covered | Key Features Tested |
|---|---|---|
| `x680_core.asn` | ITU-T X.680 | Nested `/* /* */ */` comments, inline `-- ... --` comments, tight `::=`, `BOOLEAN`, `NULL`, `OBJECT IDENTIFIER`, signed/unsigned/64-bit (`u64::MAX`)/`NamedNumber`/extensible `INTEGER`, `ENUMERATED` (root + explicit numbers + ascending extensions), `BIT STRING` (`SIZE(20)`, `NamedBitList`, extensible `SIZE(8, ...)`, `'...'B` default), `OCTET STRING` (`SIZE(2)`, `SIZE(3)`, `'...'H` default), `SEQUENCE` (`OPTIONAL`, `DEFAULT`, `COMPONENTS OF`, empty `SEQUENCE {}`, `...`, versioned `[[ 2: ... ]]`), `SEQUENCE OF` constraint precedence, extensible `CHOICE` with versioned groups, Restricted Character Strings (`NumericString`, `PrintableString`, `IA5String`, `VisibleString`, `UTF8String`, `BMPString`) with `FROM(...)`, `CONTAINING`, subtype set algebra (`\|`, `^`, `EXCEPT`, `ALL EXCEPT`, `<..`, `..<`, `MIN..MAX`). |
| `x681_x682_x683_s1ap_mini/` | ITU-T X.681, X.682, X.683 | Multi-file S1AP-like protocol (`Mini-Common.asn`, `Mini-Containers.asn`, `Mini-PDU.asn`): multi-line OID headers, `EXPORTS`/`IMPORTS`, constant value references (`maxMiniIEs`), `CLASS ... WITH SYNTAX` (`MINI-PROTOCOL-IES`, `MINI-PROTOCOL-EXTENSION`, `MINI-PROCEDURE` with optional `[SUCCESSFUL OUTCOME ...]` / `[UNSUCCESSFUL OUTCOME ...]` / `[CRITICALITY ...]` groups + `DEFAULT ignore` + `UNIQUE`), X.683 single- and multi-parameter containers (`ProtocolIE-Container`, `ProtocolIE-ContainerList`) with `{{IEsSetParam}}` double braces, X.682 same-level `({IEsSetParam}{@id})` and outer-level `({MiniProcedures}{@..procedureCode})` component-relation constraints, empty extensible `{ ... }` object sets, composed object set unions, and inline `-- ... --}\|` comment quirk. |
| `rrc_mini.asn` | ITU-T X.680, X.682 (UPER RRC style) | Multi-level `CHOICE c1` message dispatch tree, nested `[[ ... ]]` extension addition groups (unversioned and versioned), `BIT STRING (CONTAINING ...)` and `OCTET STRING (CONTAINING ...)`, homogeneous `SEQUENCE (SIZE (1..32)) OF INTEGER (0..1023)` (SIMD batch fast-path target), `WITH COMPONENTS { ..., nonCriticalExtension ABSENT }`, empty `SEQUENCE {}` placeholders, and 3GPP `-- Need N` / `-- Cond ...` metadata comments. |

### Negative Fixtures (`tests/fixtures/negative/`)

Each file MUST fail compilation with clean, structured diagnostics (accurate source spans, zero panics / stack overflows):

| Path | Expected Diagnostic |
|---|---|
| `negative/circular_param.asn` | Cyclic X.683 parameterized type instantiation (`WrapA` ↔ `WrapB`). |
| `negative/non_ascending_enum_ext.asn` | X.680 §20.5 violation: enumeration extension addition value `extDecreasing (5)` is not strictly greater than preceding `extFirst (10)`. |
| `negative/unresolved_import.asn` | Missing module `NonExistent-Module` / unresolved imported symbols `GhostType`, `ghostConstant`. |
| `negative/bad_syntax_cut.asn` | Malformed `SEQUENCE` components, broken range `INTEGER (0..)`, and unterminated nested `/* /*` block comment at EOF. |

---

## Real 3GPP Corpus (Local, Gitignored)

Real 3GPP ASN.1 specifications (matching Wireshark `v4.2.2` / `tshark 4.2.2` dissectors 1:1) are fetched locally into `.specs/3gpp/` (strictly gitignored — **never commit**):

```bash
./scripts/fetch_3gpp_asn.sh
```

This fetches 21 `.asn` modules (~50,896 lines) across:
- `.specs/3gpp/s1ap/` (3GPP TS 36.413 — 7 files)
- `.specs/3gpp/lte-rrc/` (3GPP TS 36.331 — 8 files, including NB-IoT & PC5)
- `.specs/3gpp/nr-rrc/` (3GPP TS 38.331 — 6 files, including Sidelink & PC5)

### Real-World 3GPP Syntax Quirks Observed in Wireshark `v4.2.2`

1. **Inline `-- ... --` comments closed before tokens on the same line**: `S1AP-IEs.asn:2548,2551` (`-- ... --}|`, `-- ... --},`), `S1AP-PDU-Contents.asn:556,638` (`-- ... --}|`), and `NR-RRC-Definitions.asn:17592` (`-- ... -- -- Cond L2U2N`). Lexers MUST honor X.680 §12.6.2 `--` comment closing, not treat `--` as unconditionally EOL!
2. **Integer bounds exceeding `i64::MAX`**: `S1AP-IEs.asn:1164-1165` uses `INTEGER (0..18446744073709551615)` (`u64::MAX`), plus `10000000001..4000000000000` and negative ranges (`-270..270`). Use `i128` (or big-int) in the compiler IR.
3. **Zero-whitespace `::=`**: 154 occurrences across S1AP, LTE-RRC, and NR-RRC (e.g. `CG-CandidateInfoId-r17::=`).
4. **Multi-line module headers & mismatched filenames**: S1AP modules place a multi-line OID `{ itu-t (0) ... }` before `DEFINITIONS AUTOMATIC TAGS ::=`; `S1AP-SonTransfer-IEs.asn` declares module `SonTransfer-IEs`; `PC5-RRC-Definitions` exists separately in both `lte-rrc/` and `nr-rrc/`.
5. **Empty `SEQUENCE {}` & empty extensible object sets `{ ... }`**: 364 empty `SEQUENCE {}` in LTE/NR RRC; 148 empty extensible `{ ... }` object sets in S1AP.
6. **Complex constraints**: Union + extension (`INTEGER (1..30|40|...|181,...)`), single-value extensible `SIZE` (`SIZE (16,...)`), `WITH COMPONENTS { ..., nonCriticalExtension ABSENT }` (`EUTRA-InterNodeDefinitions.asn:449-450`), 91 `OCTET STRING (CONTAINING ...)` fields, and 1,839 `SEQUENCE (SIZE (...)) OF ...` bindings.
