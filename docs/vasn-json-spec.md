# `VASN-JSON v1` Specification

> **Status**: Frozen Contract v1.0 (Phase 1) — governs `tracer/vasn-tracer`, `tracer/vasn-tracer-cli`, and `vasn-desktop` (`AGENTS.md §5`).
> **Normative Basis**: Inspired by **ITU-T X.697 (02/2021) JER** (*JSON Encoding Rules*, ECMA-404 / RFC 8259 JSON), extended with strict, deterministic, **100% lossless telecom round-trip rules** for 3GPP **S1AP (APER)**, **LTE RRC (UPER)**, and **NR RRC (UPER)** bitstreams.

---

## 1. Design Goals & Relationship to ITU-T X.697 (JER)

Standard X.697 JER (`X.697 §20–§41`) has four gaps for lossless wireless telecom tracing and re-encoding:
1. **IEEE-754 integer precision loss**: Standard JSON parsers in JS/Web (`vasn-desktop`) corrupt `INTEGER` values outside `[-(2^53 - 1), 2^53 - 1]` (`±9007199254740991`), whereas 64-bit/arbitrary-precision ASN.1 integers exceed 53 bits.
2. **Short/unaligned `BIT STRING` ergonomy vs lossless bit length**: X.697 `§24.2–§24.3` uses padded hex for fixed-size bitstrings and `{"value": hex, "length": N}` for variable-size bitstrings; telecom RRC/S1AP specs heavily use short bitstrings (1–64 bits, e.g. 20-bit `ENB-ID`, 28-bit `CellIdentity`, 3-bit flags) where literal binary strings `"010110"` are immediately human-readable and unambiguous.
3. **Unknown extensions & unresolved Open Types**: X.697 `§22` and `§41` assume all `ENUMERATED` extension indices, `SEQUENCE`/`CHOICE` extension additions, and `OPEN TYPE` contents are statically known in the schema. Real telecom captures frequently contain newer-release extensions or proprietary IE IDs that MUST survive `decode -> VASN-JSON -> encode` bit-for-bit!
4. **Bit-level provenance**: `vasn-desktop` and `vasn-tracer --with-spans` require exact `[startBit, bitLen]` spans for both values and structural overhead bits (preambles, extension markers, CHOICE indices, length determinants, APER alignment padding).

**Invariants of `VASN-JSON v1`**:
- Every `VASN-JSON v1` document is valid RFC 8259 UTF-8 JSON.
- Reserved metadata/escape keys ALWAYS start with `$` (illegal as an ASN.1 identifier per `X.680 §12.3`), guaranteeing **zero collision** with any ASN.1 component or alternative name!
- `decode_per(bytes) -> to_vasn_json() -> from_vasn_json() -> encode_per() == bytes` holds **bit-for-bit** for all valid canonical/standard APER and UPER PDUs (including unknown extensions and unresolved Open Types).
- X.697 JER encoding instructions (`ARRAY`, `BASE64`, `NAME`, `OBJECT`, `TEXT`, `UNWRAPPED`) are **NOT** applied in `VASN-JSON v1`; the mapping is uniform and schema-predictable.

---

## 2. Canonical Type-by-Type Mapping

### 2.1 `BOOLEAN` (matches `X.697 §20`)
- JSON boolean token `true` or `false` (unquoted).

### 2.2 `NULL` (matches `X.697 §26`)
- JSON token `null`.

### 2.3 `INTEGER` (extends `X.697 §21`)
- Let `MAX_SAFE_INT = 9007199254740991` ($2^{53} - 1$) and `MIN_SAFE_INT = -9007199254740991` ($-(2^{53} - 1)$).
- **Canonical Emit**:
  - If `MIN_SAFE_INT <= n <= MAX_SAFE_INT`: JSON **Number** with no fractional part or exponent (e.g., `0`, `17`, `-42`, `4294967295`).
  - If `|n| > 2^53 - 1`: JSON **String** containing exact base-10 canonical integer notation (optional leading `-`, no `+`, no leading zeros, no whitespace), e.g. `"18446744073709551615"` or `"-9223372036854775808"`.
- **Lenient Parse (Deserializer)**:
  - Accepts **both** JSON Number (exact integer, no fraction) and canonical decimal String for any `INTEGER` type, validating against target ASN.1 bounds / extension root.

### 2.4 `ENUMERATED` (extends `X.697 §22`)
- **Known enumeration value** (in root or known extension additions): JSON **String** equal to the exact ASN.1 identifier (e.g., `"reject"`, `"ms20"`, `"true"`).
- **Unknown extension enumeration index** (decoded from PER with `ext_bit = 1` and extension index `N` beyond the schema's `AdditionalEnumeration`):
  ```json
  { "$ext": 5 }
  ```
  where `$ext` is the non-negative 0-based extension index (`X.691 §14.3`) encoded via `§11.6`.
- **Deserializer**: Accepts known identifier strings OR `{"$ext": N}` (valid only on extensible `ENUMERATED` types; re-encodes with `ext_bit = 1` and extension index `N`).

### 2.5 `OCTET STRING` (matches `X.697 §25.3`, extends `§25.4`)
- **Default / Raw form**: Uppercase hexadecimal JSON **String** with even length `2 * n` (`""` for empty 0-byte octet string, `"0A1B2C"` for 3 octets).
  - Deserializer accepts both uppercase and lowercase hex (`[0-9a-fA-F]`), rejecting odd lengths or non-hex characters.
- **`OCTET STRING (CONTAINING T)` (resolved inner PDU)**:
  - **Emit (default when inner decode succeeds)**:
    ```json
    { "$containing": <VASN-JSON of T> }
    ```
    *(Note: `$containing` uses the `$` prefix to stay unambiguous from any future object forms; deserializer ALSO accepts raw hex string `"..."` as a fallback if the user supplies pre-encoded bytes or if inner decoding failed!)*
  - **Emit (when inner decode fails or is disabled via `--no-recurse-containing`)**: raw uppercase hex string `"0A1B2C"`.

### 2.6 `BIT STRING` (lossless dual form; refines `X.697 §24`)
Every `BIT STRING` value has an exact `bitLen >= 0` and MSB-first bit sequence. `VASN-JSON v1` defines two unambiguous forms:

1. **Binary String Form** (canonical emit when **`bitLen <= 64`**):
   - JSON **String** of `'0'` and `'1'` characters of exact length `bitLen` (e.g., `""` for 0 bits, `"10110"` for 5 bits, `"00010010001101000101"` for 20-bit `ENB-ID`).
   - Advantage: immediately readable in S1AP/RRC bitfields without hex-padding ambiguity.
2. **Hex + BitLen Object Form** (canonical emit when **`bitLen > 64`**):
   ```json
   { "hex": "A5F080", "bitLen": 17 }
   ```
   - `hex`: Uppercase hexadecimal string of `ceil(bitLen / 8)` octets (even number of hex digits; `""` when `bitLen == 0`), where the `bitLen` payload bits occupy the MSBs and any trailing `(8 - (bitLen % 8)) % 8` unused LSBs in the final octet **MUST be `0`**.
   - `bitLen`: Non-negative JSON integer specifying exact bit count.
3. **`BIT STRING (CONTAINING T)` (resolved inner PDU)**:
   - When inner decode succeeds (using `X.691 §11.1.3.2` unpadded UPER or `§11.1.4` padded APER as appropriate):
     ```json
     { "$containing": <VASN-JSON of T> }
     ```
   - When inner decode fails or is disabled: falls back to Binary String Form (`bitLen <= 64`) or Hex+BitLen Object Form (`bitLen > 64`) for 100% lossless round-tripping.
4. **Deserializer**: Accepts **ALL THREE** forms (`"0101..."`, `{"hex": "...", "bitLen": N}`, and `{"$containing": ...}` when type has `CONTAINING T`) regardless of `bitLen`, validating non-zero trailing pad bits as an error.

> **Why `bitLen <= 64` threshold?** All standard telecom bit-identifiers (`ENB-ID` 20b, `CellIdentity` 28b, `M-TMSI` 32b, `NAS-MAC` 32b, `InitialUE-Identity` 39b/40b, `SFN` 10b, `plmn-Identity` bitmaps) fit cleanly at `<= 64` chars, while large RRC capability/bitmap containers (`> 64` bits) stay compact in `{ "hex", "bitLen" }`!

### 2.7 Restricted & Unrestricted Character Strings (`X.697 §38–§39`)
- `IA5String`, `VisibleString` (`ISO646String`), `PrintableString`, `NumericString`, `BMPString`, `UniversalString`, `UTF8String`: standard JSON **String** containing the exact Unicode text (`X.697 §38.1`).
- Non-UTF-8 legacy octet-encoded restricted strings (`TeletexString`, `T61String`, `VideotexString`, `GraphicString`, `GeneralString`): uppercase hex JSON **String** (`X.697 §38.2`).
- `CHARACTER STRING` (unrestricted): JSON Object matching `X.680 §44.5` (`X.697 §39`).

### 2.8 `REAL` (`X.697 §23`)
- Finite base-2 real or `0`: JSON **Number** (e.g. `3.14159`, `0`).
- Special values: JSON **String** `"-0"`, `"INF"`, `"-INF"`, `"NaN"` (`X.697 Table 2`).
- Explicit base-10 real (when base is unconstrained): `{ "base10Value": <number> }` (`X.697 §23.4`).

### 2.9 `OBJECT IDENTIFIER`, `RELATIVE-OID`, Time Types (`X.697 §32–§35`, `§40`)
- `OBJECT IDENTIFIER` / `RELATIVE-OID`: dot-separated numeric arc JSON **String**, e.g. `"1.2.840.113549.1.1.1"`.
- `GeneralizedTime` / `UTCTime` / `TIME`: JSON **String** in standard ISO/ASN.1 string format (e.g. `"20261217171500Z"`).

### 2.10 `SEQUENCE` & `SET` (extends `X.697 §27.3`, `§29`)
- JSON **Object** `{ "<componentId>": <value>, ... }`:
  - Keys are the exact ASN.1 component identifiers (preserving hyphens and case).
  - Present root components appear in ASN.1 definition order (for `SEQUENCE`) or definition/canonical order (for `SET`).
  - Absent `OPTIONAL` components are **omitted** (never emitted as `null`, avoiding ambiguity with `NULL`-typed components!).
  - **`DEFAULT` components**:
    - If omitted on the wire (preamble bit = `0`): **omitted** from JSON object (preserves exact wire presence for bit-identical re-encoding!).
    - If explicitly encoded on the wire (preamble bit = `1`, e.g., composite `DEFAULT` in BASIC-PER `X.691 §19.5`): **present** in JSON object!
  - **Known extension additions** (including flattened members of known `[[ ... ]]` `ExtensionAdditionGroup`s): emitted as normal named keys inside the JSON Object (since ASN.1 guarantees unique component identifiers across root and extension additions within a `SEQUENCE`/`SET`).
  - **Unknown trailing extension additions** (present `1`-bits in the extension presence bitmap beyond the schema's known extensions, `X.691 §19.7–§19.9`):
    - Preserved under the reserved key **`"$unknownExtensions"`**:
      ```json
      {
        "knownField": 42,
        "$unknownExtensions": {
          "bitmapLen": 4,
          "entries": [
            { "index": 2, "rawHex": "804F" },
            { "index": 3, "rawHex": "01" }
          ]
        }
      }
      ```
    - `bitmapLen`: exact extension-addition bitmap length `n` decoded from the wire (`§19.8`), ensuring bit-identical re-encoding even when trailing `0`-bits exist after the last present extension!
    - `entries`: each unknown present open-type extension with its 0-based `index` in the extension bitmap and its exact complete-encoding octets `rawHex` (always `>= 1` octet per `X.691 §11.2.1`).

### 2.11 `SEQUENCE OF` & `SET OF` (matches `X.697 §28`, `§30.2`)
- JSON **Array** `[ <elem0>, <elem1>, ... ]` in wire order.

### 2.12 `CHOICE` (matches `X.697 §31.3`, extends for unknown extensions)
- **Known alternative** (root or known extension addition): single-key JSON **Object**:
  ```json
  { "<alternativeId>": <VASN-JSON value> }
  ```
  - Example with `NULL` alternative: `{ "release": null }`.
- **Unknown extension alternative** (decoded with `ext_bit = 1` and extension index `N` beyond schema's `ExtensionAdditionAlternativesList`, `X.691 §23.8`):
  ```json
  { "$ext": { "index": 3, "rawHex": "A012" } }
  ```
  - `index`: 0-based extension alternative index (`§11.6`).
  - `rawHex`: exact uppercase hex octets of the Open Type wrapper (`§11.2`).

### 2.13 `OPEN TYPE` (extends `X.697 §41` for lossless S1AP / IOC dispatch)
- **Resolved via X.681/X.682 Table / Component Relation Constraint** (e.g., S1AP `ProtocolIE-Field.value` resolved via `{@id}` in `S1AP-PROTOCOL-IES`):
  - **Inline decoded `VASN-JSON` value** of the resolved concrete type directly (matching `X.697 §41` and `AGENTS.md §5`)!
  - Example: for `id = 59` (`id-Global-ENB-ID`), `"value"` is directly `{ "pLMNidentity": "02F839", "eNB-ID": { "macroENB-ID": "00010010001101000101" } }`.
- **Unresolved Open Type** (unknown IE ID / unknown ProcedureCode, or inner decoding error with lenient fallback):
  ```json
  { "$rawHex": "123450", "$bitLen": 24 }
  ```
  - `$rawHex`: exact uppercase hex octets carried inside the Open Type wrapper (`X.691 §11.2.1`, length `n` octets).
  - `$bitLen`: exact bit length (`8 * n` for standard X.691 Open Types, kept explicit for uniformity and sub-octet diagnostic safety).
  - **Deserializer**: When encoding an Open Type, if the JSON value is `{"$rawHex": "...", "$bitLen": N}`, emit the raw bytes verbatim wrapped in an X.691 `§11.2` Open Type length determinant — enabling 100% lossless round-tripping of unknown S1AP IEs!

---

## 3. Optional Bit-Provenance Envelope (`--with-spans`)

When `vasn-tracer` is invoked with `--with-spans` (or when `vasn-desktop` requests trace provenance), the root JSON document is wrapped in a `VASN-JSON v1` provenance envelope that keeps the clean `value` tree separate from (or cross-linked to) the flat `spans` array:

```json
{
  "$schema": "vasn-json/v1+spans",
  "encoding": "APER",
  "rootType": "S1AP-PDU",
  "totalBits": 112,
  "totalBytes": 14,
  "rawHex": "0011000A000001003B0003123450",
  "value": { ... },
  "spans": [
    {
      "path": "$",
      "type": "S1AP-PDU",
      "kind": "ext_marker",
      "startBit": 0,
      "bitLen": 1,
      "bits": "0"
    },
    {
      "path": "$",
      "type": "S1AP-PDU",
      "kind": "choice_index",
      "startBit": 1,
      "bitLen": 2,
      "bits": "00",
      "detail": "initiatingMessage (0)"
    },
    {
      "path": "$.initiatingMessage.procedureCode",
      "type": "ProcedureCode",
      "kind": "align_pad",
      "startBit": 3,
      "bitLen": 5,
      "bits": "00000"
    },
    {
      "path": "$.initiatingMessage.procedureCode",
      "type": "ProcedureCode",
      "kind": "value",
      "startBit": 8,
      "bitLen": 8,
      "bits": "00010001"
    }
  ]
}
```

### 3.1 Provenance `kind` Enumeration (Aligned with `AGENTS.md §5 & §6`)

| `kind` | Meaning |
| :--- | :--- |
| `"value"` | Actual value bits of a primitive or composite node (`startBit`, `bitLen`). |
| `"ext_marker"` | 1-bit extension marker (`X.691 §13.1`, `§14.3`, `§16.6`, `§17.3`, `§19.1`, `§20.4`, `§23.5`, `§30.4`). |
| `"opt_bitmap"` | `SEQUENCE`/`SET` root `OPTIONAL`/`DEFAULT` presence bitmap (`§19.2`) or `ExtensionAdditionGroup` inner bitmap (`§19.9`). |
| `"ext_bitmap"` | `SEQUENCE`/`SET` extension additions presence bitmap (`§19.7`). |
| `"choice_index"` | `CHOICE` root or extension alternative index (`§23.6–§23.8`). |
| `"length"` | Length determinant bits (constrained, normally small length, unconstrained, or fragmentation header `§11.9`). |
| `"open_type_length"` | Outer Open Type unconstrained octet length determinant (`§11.2.2`). |
| `"align_pad"` | APER internal octet-alignment zero pad bits (`§11.1.4`). |
| `"pdu_pad"` | Final outermost PDU / Open Type trailing zero pad bits (`§11.1.3.1`, `§11.1.4`). |

- **`path` syntax**: JSONPath-style from root `$`: `.fieldName` for `SEQUENCE`/`SET`/`CHOICE`, `[i]` for `SEQUENCE OF`/`SET OF` elements, `.$containing` for decoded `CONTAINING` payloads.
- **Non-overlapping leaf partition invariant**: The union of all primitive `"value"` spans plus all structural overhead spans (`ext_marker`, `opt_bitmap`, `ext_bitmap`, `choice_index`, `length`, `open_type_length`, `align_pad`, `pdu_pad`) forms an **exact, contiguous, non-overlapping partition** of `[0, totalBits)`! (Container nodes may optionally include summary `container` spans with `startBit`/`bitLen` covering their subtree for tree-view highlighting in `vasn-desktop`.)

---

## 4. Worked Telecom Examples

### 4.1 S1AP (APER) — `S1AP-PDU` (`S1SetupRequest` with Known + Unknown IE)

```json
{
  "initiatingMessage": {
    "procedureCode": 17,
    "criticality": "reject",
    "value": {
      "protocolIEs": [
        {
          "id": 59,
          "criticality": "reject",
          "value": {
            "pLMNidentity": "02F839",
            "eNB-ID": {
              "macroENB-ID": "00010010001101000101"
            }
          }
        },
        {
          "id": 60,
          "criticality": "ignore",
          "value": "eNodeB-01"
        },
        {
          "id": 9999,
          "criticality": "ignore",
          "value": {
            "$rawHex": "4001FF",
            "$bitLen": 24
          }
        }
      ]
    }
  }
}
```

### 4.2 NR RRC (UPER) — `UL-DCCH-Message` (`RRCReconfigurationComplete` with `[[ ... ]]` Extension & Unknown Enum Extension)

```json
{
  "message": {
    "c1": {
      "rrcReconfigurationComplete": {
        "rrc-TransactionIdentifier": 2,
        "criticalExtensions": {
          "rrcReconfigurationComplete": {
            "nonCriticalExtension": {
              "uplinkTxDirectCurrentList": [100, 3299],
              "needForGapsInfoNR-r16": true,
              "futureMode": { "$ext": 4 },
              "$unknownExtensions": {
                "bitmapLen": 2,
                "entries": [
                  { "index": 1, "rawHex": "80" }
                ]
              }
            }
          }
        }
      }
    }
  }
}
```

---

## 5. Summary Cheat-Sheet for Implementers

| ASN.1 Type | `VASN-JSON v1` Canonical Output | Lossless Unknown / Special Form |
| :--- | :--- | :--- |
| `BOOLEAN` | `true` / `false` | — |
| `NULL` | `null` | — |
| `INTEGER` | Number (`\|n\| <= 2^53 - 1`) or decimal String (`\|n\| > 2^53 - 1`) | — |
| `ENUMERATED` | `"identifier"` | `{ "$ext": N }` |
| `OCTET STRING` | `"0A1B2C"` (uppercase hex) | `{ "$containing": ... }` when `CONTAINING T` resolved |
| `BIT STRING` | `"010110"` (`bitLen <= 64`) or `{"hex":"...","bitLen":N}` (`bitLen > 64`) | `{ "$containing": ... }` when `CONTAINING T` resolved |
| `REAL` | Number or `"-0"` / `"INF"` / `"-INF"` / `"NaN"` | `{ "base10Value": ... }` |
| Char Strings | `"text"` (UTF-8 JSON string) | Hex string for legacy T61/Teletex/etc. |
| `OID` / `REL-OID` | `"1.2.3.4"` | — |
| `SEQUENCE` / `SET` | `{ "field": ... }` (absent OPTIONAL/omitted DEFAULT keys omitted) | `"$unknownExtensions": { "bitmapLen": N, "entries": [...] }` |
| `SEQUENCE OF` / `SET OF` | `[ ... ]` | — |
| `CHOICE` | `{ "altName": ... }` | `{ "$ext": { "index": N, "rawHex": "..." } }` |
| `OPEN TYPE` | Inline decoded value when resolved via IOC | `{ "$rawHex": "...", "$bitLen": N }` |
