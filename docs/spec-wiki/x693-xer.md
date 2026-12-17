# ITU-T X.693 — BASIC-XER & CXER Reference (for `vasn-tracer` XML)

> **Source Standard**: Rec. ITU-T X.693 (02/2021) | ISO/IEC 8825-4:2021 (E), *Information technology – ASN.1 encoding rules: Specification of XML Encoding Rules (XER)*, Clauses `§5`, `§8` (BASIC-XER), `§9` (CXER), `§40`, Annex A.
> **Scope in `vasn`**: Used strictly by `tracer/vasn-tracer` and `vasn-desktop` for human-readable XML export/import (`AGENTS.md §5`). **EXTENDED-XER (`§10–§39`) encoding instructions are out of scope** unless explicitly added later; `vasn-tracer` emits well-formed **BASIC-XER** (pretty-printed option) and **CXER** (canonical compact option).

---

## 1. Document Structure, Prolog & Whitespace (`§8.1–§8.3`, `§9.1`, `§40`)

- **Character Encoding (`§8.1.3`)**: UTF-8.
- **XML Prolog (`§8.2`)**:
  - BASIC-XER: either empty OR `<?xml version="1.0" encoding="UTF-8"?>` (exact single-space separators, optional trailing whitespace).
  - CXER (`§9.1.1`): **MUST be empty** (no XML declaration).
- **Whitespace (`§8.1.4`)**: Only `HT (0x09)`, `LF (0x0A)`, `CR (0x0D)`, `SPACE (0x20)`.
  - BASIC-XER: allowed between lexical items and inside binary/hex strings (`§8.3.4`).
  - CXER (`§9.1.2`): **NO whitespace** between lexical items.
- **Prohibited in BASIC-XER/CXER (`§8.1.2 Note`, `§8.3.3`)**:
  - No XML processing instructions (other than the fixed prolog) and no ASN.1 comments (`--`, `/*`, `*/` are literal data if inside text, `§8.3.3`).
- **Empty-Element Tags (`§9.1.4`)**: Where allowed (e.g., `<NULL/>`, `<true/>`, `<emptySeq/>`), CXER **MUST** use the empty-element form `<tag/>` rather than `<tag></tag>`.
- **OIDs (`§40.2`)**:
  - BASIC-XER: `{joint-iso-itu-t asn1(1) xml-encoding(5) basic(0)}`
  - CXER: `{joint-iso-itu-t asn1(1) xml-encoding(5) canonical(1)}`

---

## 2. Element Naming Rules (`§8.3.1–§8.3.2`, referencing `X.680 §16.2`)

BASIC-XER uses ASN.1's `XMLTypedValue` notation (`X.680 §16.2`):

| Context | XML Element Tag Name | Notes |
| :--- | :--- | :--- |
| **Root PDU element** | Top-level `typereference` (e.g., `<S1AP-PDU>...</S1AP-PDU>`) | External module prefix stripped (`§8.3.2`: `Mod.Type` -> `<Type>`). |
| **`SEQUENCE` / `SET` component** | Component `identifier` (e.g., `<procedureCode>17</procedureCode>`) | Exact ASN.1 identifier (hyphens preserved, case-sensitive). |
| **`CHOICE` alternative** | Alternative `identifier` nested inside the enclosing element (e.g., `<S1AP-PDU><initiatingMessage>...</initiatingMessage></S1AP-PDU>`) | Exactly one child element for the chosen alternative. |
| **`SEQUENCE OF` / `SET OF` item** | **Depends on component definition (`X.680 §26.3`, `§28.3`)**:<br>1. Named component (`SEQUENCE OF item Foo`): `<item>...</item>`<br>2. Unnamed type reference (`SEQUENCE OF ChildInformation`): `<ChildInformation>...</ChildInformation>` (see `X.693 Annex A.3`)<br>3. Unnamed built-in type (`SEQUENCE OF INTEGER`): `<INTEGER>...</INTEGER>`<br>4. **EXCEPTION (`§8.3.5`, `§8.3.7`)**: `SEQUENCE OF BOOLEAN` and `SEQUENCE OF ENUMERATED` with unnamed components use **`XMLValueList`** (`<true/><false/>` or `<enumA/><enumB/>`) with **no** extra `<BOOLEAN>` / `<ENUMERATED>` wrapper! | Verify unnamed vs named component in `vasn-ir`! |

---

## 3. Type-by-Type BASIC-XER & CXER Encodings (`§8.3–§8.6`, `§9.2–§9.13`)

| ASN.1 Type | BASIC-XER Representation | CXER Canonical Restriction | Clause |
| :--- | :--- | :--- | :---: |
| **`BOOLEAN`** | `<true/>` or `<false/>` (`EmptyElementBoolean` ONLY — never literal text `true`/`false`!) | Same (`<true/>` / `<false/>`) | `§8.3.5` |
| **`INTEGER`** | Signed base-10 integer text: `<number>51</number>`, `<x>-42</x>` (`XMLSignedNumber` ONLY — named-number identifiers are NOT allowed!) | Same, no leading `+` or redundant leading `0`s | `§8.3.6` |
| **`ENUMERATED`** | Empty element with enum identifier: `<criticality><reject/></criticality>` (`EmptyElementEnumerated` ONLY!) | Same | `§8.3.7` |
| **`NULL`** | Empty content inside enclosing tag: `<foo/>` (or `<foo></foo>` in BASIC-XER) | Must use empty-element tag `<foo/>` | `§9.1.4` |
| **`BIT STRING`** | Binary digit string (`0`/`1`, optional whitespace in BASIC-XER): `<eNB-ID>00010010001101000101</eNB-ID>`. `XMLIdentifierList` is **FORBIDDEN** (`§8.3.9`). If `CONTAINING T` without `ENCODED BY`, may use `<T>...</T>` (`XMLTypedValue`). | No whitespace (`§9.3.1`). If `CONTAINING T` eligible, MUST use `XMLTypedValue` (`§9.3.1`). If `NamedBitList`, strip trailing `0` bits (`§9.3.2`). | `§8.3.9`, `§9.3` |
| **`OCTET STRING`** | Hexadecimal digit string (even count of `[0-9A-Fa-f]`, optional whitespace in BASIC-XER): `<pLMNidentity>02F839</pLMNidentity>`. If `CONTAINING T` without `ENCODED BY`, may use `<T>...</T>`. | Uppercase hex, no whitespace (`§9.4`). If `CONTAINING T` eligible, MUST use `XMLTypedValue` (`§9.4`). | `§8.3.4`, `§9.4` |
| **`REAL`** | Decimal number text; special values MUST use empty-element tags `<PLUS-INFINITY/>`, `<MINUS-INFINITY/>`, `<NOT-A-NUMBER/>` (`§8.3.8`) | Zero -> `0`; non-zero normalized `d.fEexp` (`E` uppercase, no `+`, no trailing fraction zeros except single `.0`, `§9.2`) | `§8.3.8`, `§9.2` |
| **Character Strings** | UTF-8 text content inside element tags (`<title>Director</title>`). Standard XML entities (`&lt;`, `&gt;`, `&amp;`) escaped; control chars via `X.680 §12.15` named elements or escapes. | Numeric char escapes `&#n;` / `&#xn;` forbidden (`§9.1.3`) | `§8.1.3`, `§9.1.3` |
| **`SEQUENCE`** | Child elements in component order for present components. `DEFAULT` components equal to default may be omitted or present in BASIC-XER. | Components equal to `DEFAULT` **MUST be textually present** (`§9.5`)! | `§9.5` |
| **`SET`** | Child elements in any order in BASIC-XER. | Root components sorted by canonical tag (`X.680 §8.6`, with untagged `CHOICE` smallest-root-tag rule, `§9.6.1`); extensions in definition order (`§9.6.2`); `DEFAULT`s MUST be present (`§9.6.3`). | `§9.6` |
| **`SEQUENCE OF`** | Child items in sequence order (see §2 naming rules). Empty sequence-of: `<list/>` (or `<list></list>`). | Empty-element `<list/>` when empty (`§9.1.4`). | `§8.3.1`, `§8.3.5`, `§8.3.7` |
| **`SET OF`** | Child items in any order in BASIC-XER. | Items sorted lexicographically by Unicode scalar value (ISO/IEC 10646 32-bit code point) of their CXER strings (`§9.7`). | `§9.7` |
| **`CHOICE`** | Single child element named after the chosen alternative identifier. | Same | `§8.3.1` |
| **`OBJECT IDENTIFIER` / `RELATIVE-OID`** | Dot-separated arcs (`1.2.840.113549` or named forms in BASIC-XER). | Numeric form ONLY (`XMLNumberForm`, `§9.8–§9.9`). | `§9.8–§9.9` |
| **`OPEN TYPE`** | Either `XMLTypedValue` (`<ContainedType>...</ContainedType>`) **OR** hex `xmlhstring` (e.g. raw undecoded binary bytes for display, `§8.5 Note`). | `xmlhstring` **FORBIDDEN** in CXER (`§9.12`); MUST use `XMLTypedValue`. | `§8.5`, `§9.12` |
| **Unknown Extensions** | Decoders MUST accept unexpected child elements in extensible `SEQUENCE`/`SET`/`CHOICE` and unexpected content in extensible `ENUMERATED`/constrained types (`§8.6`). | — | `§8.6` |

---

## 4. `vasn-tracer` XER Serializer / Deserializer Notes

1. **Unknown Open Type / Unknown Extension Lossless Fallback**:
   - When decoding a PER bitstream containing an unknown S1AP IE ID (unresolved Open Type), `X.693 §8.5 Note` explicitly permits emitting the raw PER octets as an uppercase `xmlhstring` (e.g., `<value>123450</value>`) in BASIC-XER!
   - When decoding an unknown `ENUMERATED` extension index `N` or unknown `SEQUENCE`/`CHOICE` extension addition from PER, `vasn-tracer` should document its lossless XML representation (or warn that standard XER cannot carry unknown binary-only extension indices without a tracer extension attribute, recommending `VASN-JSON v1` for 100% lossless unknown-extension round-tripping).
2. **S1AP Worked BASIC-XER Example** (corresponding to `x691-aper.md §8 Example 1`):
   ```xml
   <S1AP-PDU>
     <initiatingMessage>
       <procedureCode>17</procedureCode>
       <criticality><reject/></criticality>
       <value>
         <S1SetupRequest>
           <protocolIEs>
             <ProtocolIE-Field>
               <id>59</id>
               <criticality><reject/></criticality>
               <value>
                 <ENB-ID>00010010001101000101</ENB-ID>
               </value>
             </ProtocolIE-Field>
           </protocolIEs>
         </S1SetupRequest>
       </value>
     </initiatingMessage>
   </S1AP-PDU>
   ```
3. **Key Pitfalls for `vasn-tracer` XML Implementation**:
   - Do **NOT** emit `<flag>true</flag>` or `<criticality>reject</criticality>` — BASIC-XER mandates **empty-element tags** `<flag><true/></flag>` (`§8.3.5`) and `<criticality><reject/></criticality>` (`§8.3.7`)!
   - Do **NOT** emit `<INTEGER>` wrappers for `SEQUENCE` fields (only for unnamed `SEQUENCE OF INTEGER` items).
   - For `SEQUENCE OF BOOLEAN` / `SEQUENCE OF ENUMERATED` with unnamed components, emit `<flags><true/><false/></flags>` directly without `<BOOLEAN>` wrappers (`§8.3.5`, `§8.3.7`).
