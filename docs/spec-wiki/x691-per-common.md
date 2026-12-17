# ITU-T X.691 — PER Common Rules (APER & UPER Shared Core)

> **Source Standard**: Rec. ITU-T X.691 (02/2021) | ISO/IEC 8825-2:2021 (E), *Information technology – ASN.1 encoding rules: Specification of Packed Encoding Rules (PER)*.
> **Scope in `vasn`**: Normative rules shared by `vasn-codec-aper` and `vasn-codec-uper`, plus `vasn-compiler` constraint lowering. Variant-specific alignment & bit-width rules live in [`x691-aper.md`](./x691-aper.md) and [`x691-uper.md`](./x691-uper.md).

---

## 1. Conventions, Variants & Transfer Syntax OIDs (`§4`, `§6`, `§7`, `§9`, `§33`)

- **Bit ordering (`§6.1–§6.3`)**: MSB-first (big-endian). Within each octet, bit 8 is the MSB (`0x80`) and bit 1 is the LSB (`0x01`). "Octet" means 8 bits; alignment is never implied unless explicitly specified.
- **Constants (`§4`)**: `16K = 16384`, `32K = 32768`, `48K = 49152`, `64K = 65536`.
- **Algorithms & Variants (`§7.4–§7.8`)**:
  - `BASIC-PER` vs `CANONICAL-PER` (eliminates sender options: `DEFAULT` components `§19.5`, `SET OF` sorting `§22.1`, non-known-multiplier strings `§30.6.1`).
  - `ALIGNED` (APER) vs `UNALIGNED` (UPER) — no interworking (`§7.8`).
- **PER Encoding Instructions (`§9.1–§9.3`)**:
  - APER (`§9.2`): **silently ignored**.
  - UPER (`§9.3`): unknown identifying keyword -> error (`§9.3.1`); known keyword modifies encoding per X.695 (`§9.3.2`).
- **Transfer Syntax OIDs (`§33.2`)**:
  - BASIC-PER ALIGNED: `{joint-iso-itu-t asn1(1) packed-encoding(3) basic(0) aligned(0)}` (`2.1.3.0.0`)
  - BASIC-PER UNALIGNED: `{joint-iso-itu-t asn1(1) packed-encoding(3) basic(0) unaligned(1)}` (`2.1.3.0.1`)
  - CANONICAL-PER ALIGNED: `{joint-iso-itu-t asn1(1) packed-encoding(3) canonical(1) aligned(0)}` (`2.1.3.1.0`)
  - CANONICAL-PER UNALIGNED: `{joint-iso-itu-t asn1(1) packed-encoding(3) canonical(1) unaligned(1)}` (`2.1.3.1.1`)

---

## 2. Canonical Ordering of Tags & Enumerations (`§10.2`, `§14.1`, `§21`, `§23.2–§23.3`)

Tagging is invisible to PER (`§10.4.1`, `§10.6.3`) **except** to determine canonical sort order (`§10.2`, referencing `X.680 §8.6`):

1. **Tag Class Precedence (`X.680 §8.6`)**: `UNIVERSAL` < `APPLICATION` < context-specific (`[n]`) < `PRIVATE`, then ascending by tag number within each class.
2. **`SET` Root Components (`§21`)**:
   - `RootComponentTypeList` is sorted by outermost tag (`§10.2`), then encoded like a `SEQUENCE`.
   - **Untagged `CHOICE` component in `SET`**: ordered by the **smallest outermost tag** among all alternatives in its `RootAlternativeTypeList` (recursively for nested untagged `CHOICE`s) (`§21`).
   - `ExtensionAdditionList` of a `SET` is **NOT** re-sorted; encoded in textual definition order (`§21`, `§19.9`).
3. **`CHOICE` Alternatives (`§23.2–§23.3`)**:
   - `RootAlternativeTypeList`: sorted canonically by outermost tag (with recursive smallest-root-tag rule for untagged nested `CHOICE`s, `§23.3`) and assigned root indices `0, 1, ..., n`.
   - **AUTOMATIC TAGS note**: When a module uses `AUTOMATIC TAGS` (standard in 3GPP S1AP / LTE RRC / NR RRC), root alternatives receive `[0], [1], [2], ...` in textual order, so canonical order equals textual order unless explicit tags override it.
   - `ExtensionAdditionAlternativesList`: assigned sequential indices `0, 1, ...` in textual order (X.680 §29.7 requires strictly ascending tags). Version brackets `[[ ... ]]` in a `CHOICE` have **no effect** on index assignment or encoding (`§23.8 Note`).
4. **`ENUMERATED` Values (`§14.1`)**:
   - `RootEnumeration` items are sorted in **ascending order of their integer enumeration values** (NOT textual order, NOT identifier name), then assigned root indices `0, 1, ..., k-1`.
   - `AdditionalEnumeration` items (after `...`) are assigned extension indices `0, 1, ...` in ascending order of enumeration value (which X.680 requires to match textual order).

---

## 3. Effective PER-Visible Constraints (`§10.3`)

Only **PER-visible** constraints affect wire encoding (`§10.4.1`). Non-PER-visible constraints still govern application validation (`§10.3 Note`), never bit layout.

### 3.1 Visibility Matrix (`§10.3.1–§10.3.18`)

| Constraint Kind | PER-Visible? | Clause | Notes |
| :--- | :---: | :---: | :--- |
| Comments / prose constraints | **NO** | `§10.3.1` | Ignored |
| Variable constraints (X.683 formal params) | **NO** | `§10.3.2` | Note: instantiated fixed bounds in monomorphized types become normal constraints |
| User-defined constraints (`CONSTRAINED BY`) | **NO** | `§10.3.3` | Ignored |
| Table constraints (`({ObjectSet})`) | **NO** | `§10.3.4` | Used for IOC open-type dispatch/validation, NOT bit width |
| Component relation constraints (`({Set}{@id})`) | **NO** | `§10.3.5` | Drives open-type target type resolution only |
| Constraints textually dependent on table/relation constraint | **NO** | `§10.3.6`, `§3.7.26` | Even if algebraically redundant (e.g., `INTEGER (Bar \| 1..100)` where `Bar` is table-constrained) |
| Pattern constraints (`PATTERN "..."`) | **NO** | `§10.3.8` | Ignored |
| Constraints on non-known-multiplier char strings (`UTF8String`, `GeneralString`, `TeletexString`, `T61String`, `VideotexString`, `GraphicString`) | **NO** | `§10.3.7`, `§30.6` | Neither `SIZE`, `FROM`, nor `...` is PER-visible on `UTF8String`! |
| Constraints on `REAL` | **NO** | `§10.3.14` | Always CER/DER contents octets + unconstrained length |
| Constraints on useful types (`GeneralizedTime`, `UTCTime`, `ObjectDescriptor`) | **NO** | `§10.3.16`, `§10.6.5` | Ignored |
| Constraints on `ENUMERATED` / `CHOICE` / `BOOLEAN` | **NO** | `§14.3 Note`, `§23.1`, `§10.3.18` | Type-level `...` is visible (`§10.3.22`), subtype constraints are not |
| Single-value constraints on character strings (e.g. `IA5String ("foo")`) | **NO** | `§10.3.17` | Does NOT fix size or alphabet |
| `SIZE(...)` on `BIT STRING`, `OCTET STRING`, `SEQUENCE OF`, `SET OF`, known-multiplier char strings | **YES** | `§10.3.9–§10.3.10` | Subject to `§10.3.1–§10.3.8`; effective size constraint = union of all permitted sizes |
| `FROM(...)` (PermittedAlphabet) on known-multiplier char strings (`NumericString`, `PrintableString`, `VisibleString`/`ISO646String`, `IA5String`, `BMPString`, `UniversalString`) | **YES if non-extensible** | `§10.3.11–§10.3.12` | **Extensible `FROM("A".."Z", ...)` is NOT PER-visible!** |
| `INTEGER` value / range constraints (`(lb..ub)`, `(lb..MAX)`, `(0..10, ...)`) | **YES** | `§10.3.18` | `MIN` -> no lower bound; `MAX` -> no upper bound (`§11.5.2 Note`) |
| `CONTAINING T` / `ENCODED BY` on `BIT STRING` / `OCTET STRING` | **NO** (as length constraint) | `§10.3.18`, `§16.1`, `§17.1` | Does not constrain outer length; only `SIZE(...)` is PER-visible. Affects inner encoding rule (`§11.1.1`) |
| `WITH COMPONENTS` inner-type constraint on `EMBEDDED PDV` / `CHARACTER STRING` | **YES (restricted)** | `§10.3.15` | Only when restricting `syntaxes` to single value or `identification` to `fixed` |
| Property-setting constraints on `TIME` | **YES if non-extensible** | `§10.3.13` | Extensible property constraints not PER-visible |

### 3.2 Constraint Composition & Extensibility Rules (`§10.3.19–§10.3.22`, `§10.4.3`)

- **Serial application `T (C1)(C2)` (`§10.3.20`)**:
  - Non-PER-visible `C2` does not change bounds from `C1`, **BUT strips extensibility** (and extension additions) from `C1` (`X.680 §50.11`). If the final constraint in a serial chain is non-PER-visible, the type has **NO extension bit**!
  - Example (`§10.3.20 Note 2`): `IA5String (SIZE(1..4)) (FROM("ABCD", ...))` has effective size `1..4`, full `IA5String` alphabet, and NO extension bit.
- **`INTERSECTION` / `^` (`§10.3.21`)**: PER-visible; consists of the intersection of PER-visible operands (non-PER-visible operands ignored).
- **`UNION` / `|` (`§10.3.21`)**: If **any** operand is non-PER-visible, the **entire UNION is non-PER-visible**.
- **`EXCEPT` (`§10.3.21`)**: `EXCEPT` and its right-hand operand are **completely ignored** for PER visibility (whether PER-visible or not).
- **Effective bounds for `INTEGER` / `SIZE`**: PER only uses the single contiguous span `[lb, ub]` spanning the min and max of the root value set (`§11.5.2`, `§10.3.10`). Disjoint root ranges like `INTEGER (0..5 | 10..15)` have `lb = 0, ub = 15` (`range = 16`, 4 bits).
- **Root-takes-precedence (`§10.4.3`)**: If a value appears in both extension root and extension additions (e.g., `INTEGER (0..10, ..., 5)`), it MUST encode as a root value (`ext = 0`).
- **Structural extensibility (`§10.3.22`)**: `ENUMERATED`, `SEQUENCE`, `SET`, and `CHOICE` with an extension marker `...` remain extensible for PER **regardless** of subsequent subtype constraints.

---

## 4. Whole-Number Encoding Primitives (`§11.3–§11.8`)

### 4.1 Binary Integer Encodings (`§11.3`, `§11.4`)

- **Non-negative binary integer (`§11.3`)**: Big-endian unsigned binary into:
  - fixed bit-field of `k` bits, or fixed 1 or 2 octets, OR
  - **minimum octets (`§11.3.6`)**: multiple of 8 bits where the leading 8 bits are NOT all `0`, unless total length is exactly 1 octet (`0 -> 0x00`, `255 -> 0xFF`, `256 -> 0x01 0x00`).
- **2's-complement binary integer (`§11.4`)**: Big-endian signed 2's complement into **minimum octets (`§11.4.6`)**: multiple of 8 bits where the **leading 9 bits** are neither all `0` nor all `1`.
  - 1 octet: `[-128, 127]` (`-128 = 0x80`, `-1 = 0xFF`, `0 = 0x00`, `127 = 0x7F`).
  - 2 octets: `[-32768, -129]` and `[128, 32767]` (`128 = 0x00 0x80`, `-129 = 0xFF 0x7F`).
  - General `L` octets (`L >= 1`): `[-2^(8L-1), 2^(8L-1) - 1]`.

### 4.2 Constrained Whole Number (`§11.5`)

Given finite `lb <= n <= ub`, define `range = ub - lb + 1`:
- **`range == 1` (`§11.5.4`)**: **0 bits** (empty bit-field, no alignment).
- **`range >= 2`**:
  - **UPER (`§11.5.6`)**: `(n - lb)` in `ceil(log2(range))` unaligned bits. See [`x691-uper.md`](./x691-uper.md).
  - **APER (`§11.5.7`)**: 4 regimes (`2..255` bit-field, `256` 1-octet aligned, `257..65536` 2-octet aligned, `>65536` indefinite length + min octets). See [`x691-aper.md`](./x691-aper.md).

### 4.3 Normally Small Non-Negative Whole Number (`§11.6`)

Used for: `ENUMERATED` extension index (`§14.3`) and `CHOICE` extension index (`§23.8`). Always has `lb = 0`, `n >= 0`.

| Condition | Bit Layout | Alignment | Clause |
| :--- | :--- | :--- | :---: |
| `0 <= n <= 63` | `0` (1 bit) \|\| `n` in 6-bit unsigned binary (total **7 bits**) | Unaligned in both APER & UPER | `§11.6.1` |
| `n >= 64` | `1` (1 bit) \|\| length determinant (`§11.9`, unconstrained) \|\| `n` as semi-constrained whole number (`lb = 0`, min octets, `§11.7`) | `1` bit unaligned; length & value octets **octet-aligned in APER**, unaligned in UPER | `§11.6.2` |

> **Example (`n = 64`, UPER)**: `1` (1b) + `00000001` (len=1, 8b) + `01000000` (val=64, 8b) = 17 bits `1_00000001_01000000`.
> **Example (`n = 64`, APER starting at bit 0)**: `1` (1b) + `0000000` (7 pad bits) + `0x01` (len=1) + `0x40` (val=64) = 3 octets `80 01 40`.

### 4.4 Semi-Constrained Whole Number (`§11.7`)

Used when `lb` is finite and `ub` is unset (`INTEGER (lb..MAX)`), and inside `§11.6.2`:
- Encode `(n - lb)` as minimum-octet non-negative binary integer (`§11.3.6`) into `len` octets (`len >= 1`).
- Always produces the indefinite-length case (`§11.7.3`): prepend an **unconstrained** length determinant `len` (in octets, `§11.9`).
- Both length determinant and value octets are octet-aligned in APER, unaligned in UPER.

### 4.5 Unconstrained Whole Number (`§11.8`)

Used when `lb` is unset (`INTEGER`, `INTEGER (MIN..ub)`), and for **all extension values of extensible `INTEGER`** (`§13.1`):
- Encode `n` as minimum-octet 2's-complement binary integer (`§11.4.6`) into `len` octets (`len >= 1`).
- Always produces the indefinite-length case (`§11.8.2`): prepend an **unconstrained** length determinant `len` (in octets, `§11.9`).
- Both length determinant and value octets are octet-aligned in APER, unaligned in UPER.

---

## 5. Length Determinants & Fragmentation (`§11.9`)

A length determinant `n` counts one of four units (`§11.9.2`): **octets**, **bits**, **components** (`SEQUENCE OF`/`SET OF`), or **characters** (known-multiplier character strings). Not invoked when `lb == ub < 65536` (`§11.9.1`).

### 5.1 Four Length Cases (`§11.9.3.1`, `§11.9.4`)

1. **Constrained length (`ub < 65536`) (`§11.9.3.3`, `§11.9.4.1`)**:
   - Encode `n` as a constrained whole number (`§11.5`) with `[lb, ub]`.
   - **CRITICAL ZERO-LENGTH RULE (`§11.9.3.3 Note 2`, `§11.9.4.1`)**: If `n == 0`, **no associated field is appended** — in APER, this means **NO octet-alignment padding** is inserted for the absent 0-length field!
2. **Normally Small Length (`§11.9.3.4`, `§11.9.4.2`)**:
   - Used **ONLY** for the length `n` (`n >= 1`) of the extension-additions presence bitmap in `SEQUENCE`/`SET` (`§19.8`, `§11.9.3.4 Note`).
   - **`1 <= n <= 64`**: `0` (1 bit) \|\| `(n - 1)` in 6 bits (total **7 unaligned bits**; `n = 1 -> 0_000000`, `n = 64 -> 0_111111`). Followed directly by the `n`-bit bitmap (unaligned in both APER and UPER!).
   - **`n >= 65`**: `1` (1 bit, unaligned) \|\| unconstrained length determinant for `n` (`§11.9.3.5–§11.9.3.8.4`, octet-aligned in APER, unaligned in UPER) \|\| `n`-bit bitmap (in APER, because the unconstrained length determinant itself ends on an octet boundary, the bitmap starts octet-aligned; if `n >= 16384`, each `16K*m`-bit fragment is an exact multiple of 8 bits and octet-aligned per `§11.9.3.8.2 b)`).
3. **Unconstrained / Large-`ub` (`ub` unset OR `ub >= 65536`) (`§11.9.3.5–§11.9.3.8.4`, `§11.9.4.2`)**:
   - **`lb` is IGNORED** (`§11.9.3.5 Note`, `§11.9.4.2 Note`): `n` is encoded directly, NOT `n - lb`!
   - Octet-aligned in APER (`§11.9.3.6–§11.9.3.8`), unaligned in UPER (`§11.9.4.2`):

| Range of `n` | Prefix Bits | Length Field Width | Encoding of `n` | Clause |
| :--- | :--- | :--- | :--- | :---: |
| `0 <= n <= 127` | `0` (1b) | **8 bits** (1 octet) | `0` \|\| `n` (7 bits) -> `0x00..0x7F` | `§11.9.3.6` |
| `128 <= n <= 16383` (`< 16K`) | `10` (2b) | **16 bits** (2 octets) | `10` \|\| `n` (14 bits) -> `0x8080..0xBFFF` | `§11.9.3.7` |
| `n >= 16384` (`>= 16K`) | `11` (2b) | **8 bits** per fragment header | `11` \|\| `m` (6 bits, `m ∈ {1, 2, 3, 4}`) -> `0xC1..0xC4` (**Fragmentation**) | `§11.9.3.8` |

### 5.2 Fragmentation Procedure (`§11.9.3.8.1–§11.9.3.8.4`)

When `n >= 16384`:
1. Pick the **maximum** `m ∈ {1, 2, 3, 4}` such that `m * 16384 <= remaining`:
   - `remaining >= 65536 (64K)` -> `m = 4` (`0xC4`, 64K items)
   - `49152 <= remaining < 65536` -> `m = 3` (`0xC3`, 48K items)
   - `32768 <= remaining < 49152` -> `m = 2` (`0xC2`, 32K items)
   - `16384 <= remaining < 32768` -> `m = 1` (`0xC1`, 16K items)
2. Emit fragment header octet `0xC0 | m` (octet-aligned in APER, unaligned in UPER), followed by `m * 16384` units (`§11.9.3.8.2`: octets, bits, components, or characters — octet-aligned in APER for octets/bits/chars; for `SEQUENCE OF`/`SET OF`, break-points occur **between components**, `§20.6 Note 2`).
3. Reapply `§11.9` to `remaining = n - m * 16384` with `lb = 0` (`§11.9.3.8.3`).
4. **EXACT-MULTIPLE TERMINATOR (`§11.9.3.8.3 Note`)**: If `n` is an exact multiple of `16384` (e.g., `n = 16384` or `n = 65536`), after the last `16K*m` fragment, a **final terminating length octet `0x00`** MUST be emitted!
   - Example: `n = 16384` -> `[0xC1] [16384 items] [0x00]`.
   - Example (`§11.9.3.8.1 Note 2`): `n = 144K + 1 = 147457` -> `[0xC4] [64K items] [0xC4] [64K items] [0xC1] [16K items] [0x01] [1 item]`.

---

## 6. Complete Encoding, Outermost Padding & Open Types (`§11.1`, `§11.2`)

### 6.1 Outermost Type & Final Padding (`§11.1.1–§11.1.5`)

An ASN.1 type is an **outermost type** (`§11.1.1`) when its complete PER encoding is carried in:
- (a) `OCTET STRING` (including `OCTET STRING (CONTAINING T)`),
- (b) `BIT STRING` (including `BIT STRING (CONTAINING T)`),
- (c) an ASN.1 **Open Type** (`§11.2`, including `SEQUENCE`/`SET`/`CHOICE` extension additions),
- (d) `EXTERNAL` / `EMBEDDED PDV`,
- (e) a non-ASN.1 carrier protocol (top-level S1AP / RRC PDU).

| Variant & Carrier | Empty Field-List (0 bits, e.g. `NULL`, `INTEGER(5..5)`) | Non-Empty Field-List (`k` bits) | Clause |
| :--- | :--- | :--- | :---: |
| **APER** (all carriers a–e) | Replaced by **1 zero octet `0x00`** (8 bits) | Append `(8 - (k % 8)) % 8` zero bits (0..7 bits) to octet multiple | `§11.1.4` |
| **UPER** (carriers a, c, d, e — NOT `BIT STRING`) | Replaced by **1 zero octet `0x00`** (8 bits) | Append `(8 - (k % 8)) % 8` zero bits (0..7 bits) to octet multiple | `§11.1.3.1` |
| **UPER** inside `BIT STRING` (carrier b ONLY!) | Replaced by **1 zero bit `0`** (1 bit!) | **NO padding bits appended** (exact `k` bits!) | `§11.1.3.2` |

> **CRITICAL TRAP**: Because an Open Type (`§11.2.1`) converts its inner value via `§11.1` into an **octet string of length `n`**, an Open Type carrying `NULL` or a single-value `INTEGER (0)` ALWAYS encodes to **`len = 1`, payload = `0x00`** (never `len = 0`!).

### 6.2 Open Type Fields (`§11.2`)

1. Encode the concrete inner type to a complete encoding via `§11.1` -> yields `n >= 1` octets (always padded to >= 1 octet in both APER and UPER, `§11.2.1`).
2. Emit an **unconstrained length determinant** `n` (units = octets, `§11.9`) followed by the `n` octets (octet-aligned in APER, unaligned in UPER, `§11.2.2`).
3. If `n >= 16384`, fragmentation (`§11.9.3.8`) splits the raw open-type octet stream at `16K*m`-octet boundaries without regard to inner field boundaries (`§11.2.2 Note`).

---

## 7. Extension Mechanics Across All Extensible Types

| ASN.1 Type | Extension Marker Bit | Root Value (`ext = 0`) | Extension Value (`ext = 1`) | Clause |
| :--- | :--- | :--- | :--- | :---: |
| **`INTEGER (lb..ub, ...)`** | 1 bit before value | Constrained `[lb, ub]` (`§13.2`) | **Unconstrained** signed 2's-complement (`§11.8` + `§13.2.6 b)`), NOT semi-constrained! | `§13.1` |
| **`ENUMERATED { r0, r1, ..., e0 }`** | 1 bit before index | Constrained `[0, N_root - 1]` (0 bits if `N_root == 1`) | Normally small non-negative whole number (`§11.6`, `lb = 0`) of extension index `0, 1, ...` | `§14.3` |
| **`BIT STRING (SIZE(lb..ub, ...))`** | 1 bit before length/bits | Fixed/constrained `[lb, ub]` (`§16.8–§16.11`) | Semi-constrained length (`§11.9`, unconstrained encoding) + bits (`§16.11`) | `§16.6` |
| **`OCTET STRING (SIZE(lb..ub, ...))`** | 1 bit before length/octets | Fixed/constrained `[lb, ub]` (`§17.5–§17.8`) | Semi-constrained length (`§11.9`, unconstrained encoding) + octets (`§17.8`) | `§17.3` |
| **`SEQUENCE OF` / `SET OF` `(SIZE(lb..ub, ...))`** | 1 bit before length/items | Fixed/constrained `[lb, ub]` (`§20.5–§20.6`) | Semi-constrained length (`§11.9`, unconstrained encoding) + items (`§20.6`) | `§20.4` |
| **Known-multiplier Char String `(SIZE(... , ...))`** | 1 bit before length/chars | Effective size + effective permitted alphabet | No size constraint (unconstrained char count) + effective permitted alphabet (`§10.3.12`) | `§30.4` |
| **`CHOICE { r0, ..., e0 }`** | 1 bit before index | Root index constrained `[0, N_root - 1]` (0 bits if `N_root == 1`) + chosen alt | Extension index as normally small non-neg whole number (`§11.6`) + chosen alt wrapped as **Open Type (`§11.2`)** | `§23.5–§23.8` |
| **`SEQUENCE` / `SET` `{ root, ..., ext }`** | 1 bit **first** (before optional preamble bitmap!) | Optional bitmap + present root components | Optional bitmap + present root components + **Extension Additions section** (see §7.1) | `§19.1–§19.9` |

### 7.1 `SEQUENCE` / `SET` Extension Additions & `[[ ... ]]` Groups (`§19.6–§19.9`)

When a `SEQUENCE` or `SET` has extension bit = `1`:
1. **Root section completes first**: `[ext_bit=1]` -> `[root OPTIONAL/DEFAULT bitmap (k bits)]` -> `[present root components, including any root components after a second "..." marker (§19.9 Note 2)]`.
2. **Extension addition count (`§19.8`)**: `n >= 1` encoded as a **normally small length** (`§11.9.3.4`), where `n` is the total number of extension additions known to the sender (each standalone component counts as 1; each `[[ ... ]]` `ExtensionAdditionGroup` counts as **1**!).
3. **Extension addition presence bitmap (`§19.7`)**: `n` bits (MSB = first extension addition, `1` = present, `0` = absent).
4. **Present extension additions (`§19.9`)**: For each bit set to `1` in the bitmap, in textual order:
   - **Standalone component**: Encoded as an **Open Type (`§11.2`)** (unconstrained octet length + complete encoding `>= 1` octet).
   - **`ExtensionAdditionGroup` `[[ a T1 OPTIONAL, b T2 ]]`**:
     - Treated as an inner non-extensible `SEQUENCE` (`§19.2–§19.6`): its own optional/default bitmap (for OPTIONAL/DEFAULT members inside the group) + present members inside the group.
     - That inner `SEQUENCE` is then wrapped as an **Open Type (`§11.2`)** (complete encoding padded to octet multiple `>= 1` octet + unconstrained octet length).
     - **All-absent rule (`§19.9`)**: If ALL members of an `ExtensionAdditionGroup` are absent (possible when all are `OPTIONAL`/`DEFAULT`), the group MUST NOT be encoded as an empty open type; its bit in the outer extension bitmap MUST be `0`!
5. **Forward-compatibility skipping**: Unknown trailing `1`-bits beyond the decoder's known extension count are skipped cleanly because every extension addition is length-prefixed via Open Type (`§11.2`).

---

## 8. Quick Reference: Type-by-Type Common Rules (`§12–§31`)

| Type | Clause | Common Structure |
| :--- | :---: | :--- |
| `BOOLEAN` | `§12` | 1 unaligned bit (`0` = FALSE, `1` = TRUE). |
| `INTEGER` | `§13` | Ext bit (if `...`) -> single value (0 bits) / constrained (`§11.5`) / semi-constrained (`§11.7`) / unconstrained (`§11.8`). |
| `ENUMERATED` | `§14` | Root sorted by enum value -> index `0..N-1`. Ext bit if `...`; ext index via `§11.6`. |
| `REAL` | `§15` | Unconstrained length determinant (octets) + CER/DER contents octets (`X.690 §11.3`). |
| `BIT STRING` | `§16` | Ext bit (if `...`). `NamedBitList` trailing-zero normalization (`§16.2–§16.3`). `ub==0` -> 0 bits (`§16.8`). |
| `OCTET STRING` | `§17` | Ext bit (if `...`). `ub==0` -> 0 bits (`§17.5`). |
| `NULL` | `§18` | **0 bits** (nothing added to field-list). Becomes `0x00` only if outermost (`§11.1.3.1`, `§11.1.4`) or `0` bit if UPER-in-BIT-STRING (`§11.1.3.2`). |
| `SEQUENCE` | `§19` | `[ext_bit]` + `[root opt/def bitmap]` + `[present root fields]` + `[if ext_bit==1: nsl + ext_bitmap + open-type ext fields]`. If root opt/def count `>= 64K`, bitmap fragmented via `§11.9` (`§19.3`). |
| `SEQUENCE OF` | `§20` | `[ext_bit]` + `[len determinant if !(lb==ub<64K)]` + `[n components]`. |
| `SET` | `§21` | Sort root by canonical tag (`§10.2`), then encode identically to `SEQUENCE`. Extensions stay in definition order. |
| `SET OF` | `§22` | BASIC-PER: same as `SEQUENCE OF` (`§22.2`). CANONICAL-PER: sort encoded components as zero-padded bit strings (`§22.1`). |
| `CHOICE` | `§23` | `[ext_bit]` + `[index: 0 bits if 1 root alt & root chosen; constrained [0..n] if root; §11.6 if ext]` + `[alt value, or Open Type if ext]`. |
| `OBJECT IDENTIFIER` / `RELATIVE-OID` | `§24–§25` | Unconstrained octet length + BER contents octets (octet-aligned in APER). |
| `Restricted Character String` | `§30` | Known-multiplier (`NumericString`, `PrintableString`, `VisibleString`, `IA5String`, `BMPString`, `UniversalString`): char width `b` + compaction (`§30.5`). Others (`UTF8String`, etc.): BER/DER octets + unconstrained length (`§30.6`). |
| `DEFAULT` omission | `§19.5` | CANONICAL-PER: MUST omit when equal to default. BASIC-PER: MUST omit for **simple types** (`§3.7.25`: boolean, integer, enum, bitstring, octetstring, null, oid, char string, etc.); sender's option for composite types (`SEQUENCE`, `SEQUENCE OF`, `CHOICE`, etc.). Decoders MUST accept both present and absent for composite `DEFAULT`s! |
