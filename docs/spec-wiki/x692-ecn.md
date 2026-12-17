# ITU-T X.692 — Encoding Control Notation (ECN) Scope Reference

> **Source Standard**: Rec. ITU-T X.692 (02/2021) | ISO/IEC 8825-3:2021 (E), *Information technology – ASN.1 encoding rules: Specification of Encoding Control Notation (ECN)*.
> **`vasn` Project Scope**: **OUT OF SCOPE** for `vasn` compiler and codecs (`AGENTS.md §1`). `vasn` strictly targets ITU-T **X.691 APER & UPER** with zero ECN runtime or grammar overhead. This page documents X.692 concepts solely so contributors can recognize ECN constructs if encountered in external ASN.1 ecosystems.

---

## 1. Purpose of ITU-T X.692 (`§1`, `§9`)

Standard ASN.1 encoding rules (PER, BER, OER, XER, JER) apply fixed, uniform wire formats across an entire abstract syntax. **ECN (Encoding Control Notation)** is a companion specification language that allows protocol designers to override or define custom bit-level wire layouts (e.g., legacy bit-packed framing, custom length/tag determinants, padding policies, non-octet-padded outer encodings per `X.691 §11.1.1 Note 2`, or bit-reversal) without altering the ASN.1 abstract syntax module.

---

## 2. Core ECN Concepts (`§9.1–§9.27`, `§11–§25`)

| Concept | Clause | Summary |
| :--- | :---: | :--- |
| **Encoding Definition Module (EDM)** | `§9.19`, `§14` | Defines encoding classes, encoding structures, encoding objects, and encoding object sets (custom encoding rules). |
| **Encoding Link Module (ELM)** | `§9.20`, `§12` | Binds an ASN.1 module's top-level types to a combined encoding object set via `ENCODE <Type> WITH <EncodingObjectSet>`. |
| **Encoding Classes (`#...`)** | `§8.5`, `§9.2`, `§9.6` | Every ASN.1 type/constructor has a built-in `#`-prefixed encoding class: `#INTEGER`, `#BOOLEAN`, `#ENUMERATED`, `#BIT-STRING`, `#OCTET-STRING`, `#SEQUENCE`, `#SEQUENCE-OF`, `#CHOICE`, `#OPEN-TYPE`, `#OPTIONAL`, `#TAG`, `#PAD`, `#OUTER`, `#TRANSFORM`, plus `#<TypeRef>` for implicitly generated encoding structures (`§9.2.2.2`). |
| **Encoding Structures** | `§9.3`, `§11.4`, `§16.2` | Field-level layouts built from bit-field classes (`#BITS`, `#OCTETS`, `#INT`, `#CHARS`, `#BOOL`, `#NUL`) and constructors (`#CONCATENATION`, `#REPETITION`, `#ALTERNATIVES`). |
| **Encoding Objects & Sets** | `§9.4–§9.5`, `§17–§18` | Concrete bit-encoding definitions for a class, grouped into `#ENCODINGS` sets (at most one object per class, `§9.5.2`). Built-in sets exist for `PER-BASIC-ALIGNED`, `PER-BASIC-UNALIGNED`, `PER-CANONICAL-ALIGNED`, `PER-CANONICAL-UNALIGNED`, and BER variants (`§18.2`). |
| **Value Mappings & `#TRANSFORM`** | `§9.17–§9.18`, `§19`, `§24` | Maps ASN.1 abstract values onto encoding-structure fields (explicit values, value ordering, distribution, or `#TRANSFORM` chains such as `int-to-bits`, `char-to-bits`). |
| **Reference Fields & Determinants** | `§9.15`, `§22.4–§22.7` | Allows one field (e.g., an explicit header length or selector) to determine the length, optionality, repetition count, or choice alternative of another field. |
| **`#OUTER` Class** | `§25` | Controls outermost framing (e.g., disabling X.691 `§11.1.3.1`/`§11.1.4` final octet padding or specifying non-zero pad patterns). |

---

## 3. `vasn` Boundary & Compiler Behavior

1. **No EDM/ELM Parsing**: `vasn-compiler` does **not** parse `.ecn` EDM/ELM files or `#`-prefixed ECN encoding classes/structures.
2. **3GPP S1AP / LTE RRC / NR RRC**: None of 3GPP TS 36.413 (S1AP), TS 36.331 (LTE RRC), or TS 38.331 (NR RRC) normatively rely on X.692 ECN modules — they specify pure X.691 `BASIC-PER ALIGNED` (S1AP) and `BASIC-PER UNALIGNED` (RRC).
3. **Diagnostic Policy**: If an input file contains `ENCODING-DEFINITIONS` or `LINK-DEFINITIONS` headers (`X.692 §8.4`, `§12`, `§14`), `vasn-compiler` should reject it cleanly with a clear unsupported-feature diagnostic rather than misparsing it as an ASN.1 module.
4. **Zero Hot-Path Cost**: No ECN hooks, dynamic encoding-object dispatch, or custom padding flags may be added to `vasn-ir`, `vasn-codec-aper`, or `vasn-codec-uper` (`AGENTS.md §1`).
