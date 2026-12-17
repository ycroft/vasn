# ITU-T X.691 — APER (Aligned PER) Specification Reference

> **Source Standard**: Rec. ITU-T X.691 (02/2021) | ISO/IEC 8825-2:2021 (E), ALIGNED variant (`BASIC-PER ALIGNED` / `CANONICAL-PER ALIGNED`).
> **Primary `vasn` Target**: 3GPP **S1AP (TS 36.413)**, NGAP, X2AP, F1AP, E1AP (`codec/vasn-codec-aper`).
> **Shared PER core**: See [`x691-per-common.md`](./x691-per-common.md) for PER-visible constraints (`§10.3`), canonical ordering (`§10.2`), fragmentation (`§11.9.3.8`), and extension mechanics.

---

## 1. APER Alignment Model (`§10.5.3`, `§11.1.4`)

In APER, every field produced into the field-list is tagged as either:
- **Unaligned bit-field**: concatenated directly at the current bit cursor `pos` with **no** padding.
- **Octet-aligned bit-field**: before concatenating, insert `pad = (8 - (pos % 8)) % 8` zero bits (`0..7` bits) so the field starts on an octet boundary (`pos % 8 == 0`).
  - **Zero-length exception (`§11.1.4 Note 2`, `§11.9.3.3 Note 2`)**: A zero-length octet-aligned bit-field is NEVER added to the field-list and therefore **NEVER triggers octet-alignment padding**!
- **Final PDU padding (`§11.1.4`)**:
  - Empty complete encoding (0 bits) -> replaced by **1 zero octet `0x00`**.
  - Non-empty complete encoding (`k` bits) -> padded at the end with `(8 - (k % 8)) % 8` zero bits.
  - This holds for **ALL** outermost carriers (`§11.1.1 a)–e)`), including `BIT STRING (CONTAINING T)`.

---

## 2. APER Constrained Whole Number (`§11.5.7`, `§13.2`)

Given finite `lb <= n <= ub`, `range = ub - lb + 1`, offset `v = n - lb`:

| `range = ub - lb + 1` | Case Name | Clause | Align Before? | Length Determinant? | Value Encoding |
| :--- | :--- | :---: | :---: | :---: | :--- |
| `1` (`lb == ub`) | Single value | `§11.5.4` | **NO** | None | **0 bits** |
| `2` | Bit-field | `§11.5.7.1` | **NO** | None | 1 bit (`v`) |
| `3..4` | Bit-field | `§11.5.7.1` | **NO** | None | 2 bits (`v`) |
| `5..8` | Bit-field | `§11.5.7.1` | **NO** | None | 3 bits (`v`) |
| `9..16` | Bit-field | `§11.5.7.1` | **NO** | None | 4 bits (`v`) |
| `17..32` | Bit-field | `§11.5.7.1` | **NO** | None | 5 bits (`v`) |
| `33..64` | Bit-field | `§11.5.7.1` | **NO** | None | 6 bits (`v`) |
| `65..128` | Bit-field | `§11.5.7.1` | **NO** | None | 7 bits (`v`) |
| `129..255` | Bit-field | `§11.5.7.1` | **NO** | None | 8 bits (`v`) — **UNALIGNED!** |
| **`256`** | One-octet | `§11.5.7.2` | **YES** | None | 1 octet (`v`, aligned!) |
| **`257..65536`** (`64K`) | Two-octet | `§11.5.7.3` | **YES** | None | 2 octets (`v`, big-endian, aligned!) |
| **`> 65536`** | Indefinite length | `§11.5.7.4`, `§13.2.6 a)` | **Length**: per `§11.5.7` on `[1..max_octets]`<br>**Value**: **YES** | **Constrained** `len ∈ [1..max_octets]`! | `len` octets (`v` in min unsigned octets, `§11.3.6`, aligned!) |

### Crucial APER Constrained-Integer Boundaries
1. **`range == 255` vs `range == 256` (`§11.5.7.1` vs `§11.5.7.2`)**:
   - `INTEGER (0..254)` has `range = 255`: 8 bits, **NOT octet-aligned**!
   - `INTEGER (0..255)` (e.g., S1AP `ProcedureCode ::= INTEGER (0..255)`) has `range = 256`: 8 bits, **OCTET-ALIGNED**!
2. **`range == 257` (`§11.5.7.3`)**:
   - `INTEGER (0..256)` has `range = 257`: jumps immediately to **2 octet-aligned octets (16 bits)**!
3. **`range == 65536` vs `range == 65537` (`§11.5.7.3` vs `§11.5.7.4`)**:
   - `INTEGER (0..65535)` (e.g., S1AP `ProtocolIE-ID ::= INTEGER (0..65535)`) has `range = 65536`: **2 octet-aligned octets**, NO length determinant.
   - `INTEGER (0..65536)` has `range = 65537`: indefinite-length case! `max_octets = ceil(bit_length(ub - lb) / 8) = ceil(17 / 8) = 3`. So `len ∈ [1..3]` (`len_range = 3` -> **2 unaligned bits** encoding `len - 1`), THEN **align to octet boundary**, THEN emit `len` octets of `v = n - lb` (`§13.2.6 a)`).
   - **Formula for `max_octets` (`§13.2.6 a)`)**:
     ```text
     span = ub - lb   // note: max possible value of (n - lb) is (ub - lb) = range - 1
     max_octets = if span == 0 { 1 } else { (bit_length(span) + 7) / 8 }
     ```
   - Example from `§13.2.6 a) Note`: `foo INTEGER (256..1234567) ::= 256`:
     - `span = 1234567 - 256 = 1234311 = 0x12D587` -> `max_octets = 3`.
     - `len` constrained to `[1..3]` -> `len_range = 3` -> 2-bit unaligned field.
     - `v = 256 - 256 = 0` -> fits in `len = 1` octet (`0x00`).
     - Encode `len - 1 = 0` in 2 bits (`00`), align to octet boundary (`0..6` zero bits), emit `0x00`.
     - Starting at bit 0: `00_000000 00000000` (`0x00 0x00`). Starting at bit 6: `00 00000000` (0 pad bits!).
4. **S1AP 32-bit / 40-bit counters (`INTEGER (0..4294967295)` etc.)**:
   - `INTEGER (0..4294967295)`: `span = 0xFFFFFFFF` -> `max_octets = 4` -> `len ∈ [1..4]` (`len_range = 4` -> **2 unaligned bits** `len - 1`), align, then `len` octets (`1..4`).
   - `INTEGER (0..10000000000)` (`BitRate` in S1AP!): `span = 0x2_540BE400` (34 bits) -> `max_octets = 5` -> `len ∈ [1..5]` (`len_range = 5` -> **3 unaligned bits** `len - 1`), align, then `len` octets (`1..5`).
5. **Semi-constrained (`§11.7`) & Unconstrained (`§11.8`) & Extensible `INTEGER` (`§13.1`)**:
   - Length determinant is **unconstrained** (`§13.2.6 b)` -> `§11.9.3.6`, octet-aligned 1 octet for `len <= 127`), followed directly by `len` octets (already aligned).
   - If extensible `INTEGER (0..100, ...)` has extension bit = `1`: the extension bit (`1`) is unaligned, then the unconstrained length determinant aligns to octet boundary before emitting `len` + 2's-complement octets!

---

## 3. APER Length Determinant Alignment Rules (`§11.9.3`)

| Length Regime | Align Before Length? | Length Width | Align After Length (Before Payload)? | Clause |
| :--- | :---: | :--- | :--- | :---: |
| Fixed (`lb == ub < 65536`) | N/A (no length) | 0 bits | Depends on type (see §4–§6 below!) | `§11.9.1` |
| Constrained `ub < 65536`, `range <= 255` | **NO** | `ceil(log2(range))` bits (1..8b) | Depends on payload type AND **`n > 0`**! (If `n == 0`: **NO align!**) | `§11.9.3.3` |
| Constrained `ub < 65536`, `range == 256` | **YES** | 1 octet | Already aligned (if `n > 0` payload is aligned) | `§11.9.3.3`, `§11.5.7.2` |
| Constrained `ub < 65536`, `257 <= range <= 65536` | **YES** | 2 octets | Already aligned | `§11.9.3.3`, `§11.5.7.3` |
| Normally Small Length (`1 <= n <= 64`) | **NO** | 7 bits (`0` + 6b `n-1`) | **NO** (extension presence bitmap is unaligned!) | `§11.9.3.4`, `§19.8` |
| Normally Small Length (`n >= 65`) | `1` bit: **NO**; length: **YES** | `1` (1b) + pad + unconstrained length | Already aligned | `§11.9.3.4` |
| Unconstrained / `ub >= 65536` (`n <= 127`) | **YES** | 1 octet (`0xxxxxxx`) | Already aligned | `§11.9.3.6` |
| Unconstrained / `ub >= 65536` (`128 <= n < 16K`) | **YES** | 2 octets (`10xxxxxx xxxxxxxx`) | Already aligned | `§11.9.3.7` |
| Unconstrained / `ub >= 65536` (`n >= 16K`) | **YES** | 1 octet (`11mmmmmm`, `m=1..4`) per fragment | Already aligned (between `SEQUENCE OF` fragments, next fragment header realigns to octet boundary!) | `§11.9.3.8` |

---

## 4. APER `BIT STRING` (`§16`) & `OCTET STRING` (`§17`) Alignment Table

### 4.1 `BIT STRING` (`§16.6–§16.11`)

| Constraint | Ext Bit? | Length Determinant | Payload Alignment | Clause |
| :--- | :---: | :--- | :--- | :---: |
| `SIZE (0)` (`ub == 0`) | No | None | None (**0 bits emitted**) | `§16.8` |
| Fixed `lb == ub`, **`1 <= ub <= 16`** | If `...` (`0`) | None | **UNALIGNED** (`ub` bits directly!) | `§16.9` |
| Fixed `lb == ub`, **`17 <= ub <= 65535`** | If `...` (`0`) | None | **OCTET-ALIGNED** (`ub` bits, **trailing bits NOT padded** to octet!) | `§16.10` |
| Variable `lb != ub`, `ub < 65536` | If `...` (`0`) | Constrained `[lb..ub]` (`§11.9.3.3`) | If `n == 0`: **NO align!**<br>If `n > 0`: **OCTET-ALIGNED** (`n` bits, no trailing pad) | `§16.11`, `§11.9.3.3 Note 2` |
| Unconstrained, `ub >= 65536`, or Ext (`ext == 1`) | If `...` (`1`) | Unconstrained (`§11.9.3.5–§11.9.3.8`) | **OCTET-ALIGNED** (already aligned after length; `n` bits, no trailing pad) | `§16.6`, `§16.11` |

> **CRITICAL APER TRAP (`§16.10` & `§16.11`)**: A `BIT STRING` aligns **BEFORE** its bit payload, NEVER **AFTER**! E.g. `BIT STRING (SIZE (20))` (like S1AP `ENB-ID ::= BIT STRING (SIZE (20))`) aligns to an octet boundary, emits 20 bits (2.5 octets), and leaves the bit cursor at `bit_offset = 4`! The next field (e.g. a 1-bit extension marker or small field) packs immediately into bit 4 without padding unless that next field itself requires alignment!

### 4.2 `OCTET STRING` (`§17.3–§17.8`)

| Constraint | Ext Bit? | Length Determinant | Payload Alignment | Clause |
| :--- | :---: | :--- | :--- | :---: |
| `SIZE (0)` (`ub == 0`) | No | None | None (**0 bits emitted**) | `§17.5` |
| Fixed `lb == ub`, **`1 <= ub <= 2`** | If `...` (`0`) | None | **UNALIGNED** (`8 * ub` bits directly!) | `§17.6` |
| Fixed `lb == ub`, **`3 <= ub <= 65535`** | If `...` (`0`) | None | **OCTET-ALIGNED** (`ub` octets) | `§17.7` |
| Variable `lb != ub`, `ub < 65536` | If `...` (`0`) | Constrained `[lb..ub]` (`§11.9.3.3`) | If `n == 0`: **NO align!**<br>If `n > 0`: **OCTET-ALIGNED** (`n` octets) | `§17.8`, `§11.9.3.3 Note 2` |
| Unconstrained, `ub >= 65536`, or Ext (`ext == 1`) | If `...` (`1`) | Unconstrained (`§11.9.3.5–§11.9.3.8`) | **OCTET-ALIGNED** (already aligned after length; `n` octets) | `§17.3`, `§17.8` |

> **S1AP Example (`§17.6` vs `§17.7`)**:
> - `TAC ::= OCTET STRING (SIZE (2))` -> `ub == lb == 2 <= 2` -> **UNALIGNED** 16 bits!
> - `PLMNidentity ::= OCTET STRING (SIZE (3))` -> `ub == lb == 3 > 2` -> **OCTET-ALIGNED** 3 octets!
> - `MME-Code ::= OCTET STRING (SIZE (1))` -> `ub == lb == 1 <= 2` -> **UNALIGNED** 8 bits!

---

## 5. APER Restricted Character Strings (`§30`)

### 5.1 Known-Multiplier Types (`§30.1`, `§30.5`)

Applies ONLY to: `NumericString`, `PrintableString`, `VisibleString` (`ISO646String`), `IA5String`, `BMPString`, `UniversalString`.

1. **Character bit-width $b_A$ (`§30.5.2`)**:
   - Let $N = |\text{effective permitted alphabet}|$.
   - $B$ = smallest integer such that $2^B \ge N$ (for $N \ge 2$, $B = \lceil \log_2 N \rceil \ge 1$; edge case $N = 1$: $B = 0$ in UPER, whereas literal "smallest power of 2 $\ge B$" gives $B_2 = 2^0 = 1$ in APER — treat `N = 1` carefully and cross-check against `tshark` if encountered).
   - **$b_A = B_2$ = smallest power of 2 $\ge B$** (i.e., $b_A \in \{1, 2, 4, 8, 16, 32\}$).

| Built-in Unconstrained Type | Alphabet Size $N$ | Code Range | $B = \lceil\log_2 N\rceil$ | APER $b_A$ | $2^{b_A}-1 \ge \text{max}$? | Compacted? (`§30.5.4`) |
| :--- | :---: | :---: | :---: | :---: | :---: | :---: |
| `NumericString` | 11 | `32, 48..57` | 4 | **4** | `15 < 57` -> **NO** | **YES** (`' '=0, '0'=1..'9'=10`) |
| `PrintableString` | 74 | `32..122` | 7 | **8** | `255 >= 122` -> YES | No (raw ASCII) |
| `VisibleString` | 95 | `32..126` | 7 | **8** | `255 >= 126` -> YES | No (raw ASCII) |
| `IA5String` | 128 | `0..127` | 7 | **8** | `255 >= 127` -> YES | No (raw ASCII) |
| `BMPString` | BMP (`§41.15`, range `0..65535` per `§30.5.3`) | `0..65535` | 16 | **16** | `65535 >= 65535` -> YES | No (raw UCS-2) |
| `UniversalString` | $2^{32}$ | `0..2^{32}-1` | 32 | **32** | YES | No (raw UCS-4) |

2. **Character alignment boundary (`§30.5.6`, `§30.5.7`) — WATCH THE `== 16` DIFFERENCE!**:
   - **Fixed length (`aub == alb < 65536`, `§30.5.6`)**: No length determinant. Payload is octet-aligned iff **`aub * b_A > 16`** (`aub * b_A == 16` is **NOT** aligned!).
   - **Variable length (`aub != alb` or `aub >= 65536` or `aub` unset, `§30.5.7`)**: Length determinant via `§11.9.3` (units = characters). Payload (when `n > 0`) is octet-aligned iff **`aub` is unset OR `aub * b_A >= 16`** (`aub * b_A == 16` **IS** aligned!).
   - Example: `IA5String (SIZE(2))` (`aub = alb = 2, b_A = 8, aub*b_A = 16`): **UNALIGNED** (`§30.5.6`).
   - Example: `IA5String (SIZE(1..2))` (`aub = 2, b_A = 8, aub*b_A = 16`): **1-bit length + OCTET-ALIGNED payload** (`§30.5.7 Note`)!

### 5.2 Non-Known-Multiplier Character Strings (`§30.6`)

`UTF8String`, `GeneralString`, `TeletexString`, `T61String`, `VideotexString`, `GraphicString`:
- ALL constraints (`SIZE`, `FROM`, `...`) are **NOT PER-visible** (`§10.3.7`, `§30.6`).
- Encoded as: **octet-aligned unconstrained octet-length determinant** (`§11.9.3.5–§11.9.3.8`) + **UTF-8 / BER octets** (`§30.6.1–§30.6.3`).

---

## 6. Composite Types Alignment Points (`§19`, `§20`, `§21`, `§23`)

- **`SEQUENCE` / `SET` (`§19`, `§21`)**:
  - Extension bit (`§19.1`): 1 unaligned bit.
  - Root `OPTIONAL`/`DEFAULT` bitmap (`§19.2`): `k` unaligned bits (if `k < 65536`; fragmented if `k >= 65536`, `§19.3`).
  - Components themselves do **NOT** automatically align at component boundaries — alignment occurs **ONLY** when a component's own primitive encoding requires an octet-aligned bit-field!
  - Extension additions (`§19.7–§19.9`):
    - Count `n` (`§19.8`): normally small length (`§11.9.3.4`: 7 unaligned bits if `1..64`).
    - Presence bitmap (`§19.7`): `n` unaligned bits.
    - Each present extension addition (`§19.9`): wrapped as **Open Type (`§11.2`)**, whose unconstrained length determinant **forces octet alignment** before each extension addition's length octet!
- **`SEQUENCE OF` / `SET OF` (`§20`, `§22`)**:
  - Extension bit (if `SIZE(..., ...)`): 1 unaligned bit (`§20.4`).
  - Length determinant (if not fixed `lb == ub < 65536`): `§11.9.3` (aligned iff constrained with `range >= 256` OR unconstrained/`ub >= 65536`).
  - **NO automatic alignment before or between elements**! Elements simply append their own field-lists (which align only if the element's own fields require alignment).
- **`CHOICE` (`§23`)**:
  - Extension bit (if `...`): 1 unaligned bit (`§23.5`).
  - Root choice index (`§23.6–§23.7`): constrained integer `[0..N_root - 1]` (0 bits if `N_root == 1`; unaligned if `N_root <= 255`; aligned 1 octet if `N_root == 256`; aligned 2 octets if `257..65536`).
  - Chosen root alternative: no extra alignment beyond the alternative's own fields.
  - Extension choice index (`§23.8`): normally small non-negative whole number (`§11.6`, 7 unaligned bits for `0..63`), followed by chosen extension alternative as **Open Type (`§11.2`)** (whose length determinant **forces octet alignment**!).

---

## 7. S1AP-Critical APER Traps Checklist

1. **Open Type Alignment & 1-Octet Minimum (`§11.2`, `§11.1.4`)**:
   - S1AP `InitiatingMessage.value` and `ProtocolIE-Field.value` are Open Types.
   - Before the Open Type length determinant, APER **aligns to an octet boundary** (`§11.9.3.6`).
   - Even if the inner IE is `NULL` or a 1-bit `BOOLEAN`, its complete encoding inside the Open Type is padded to a whole number of octets (`>= 1` octet), so `len >= 1`.
2. **S1AP `ProtocolIE-Container` Header Alignment**:
   - `ProtocolIE-Field ::= SEQUENCE { id ProtocolIE-ID (0..65535), criticality Criticality (ENUM 3 values), value OpenType }`.
   - `id`: `range = 65536` -> **octet-aligned 2 octets** (`§11.5.7.3`).
   - `criticality`: 3 root enums (`reject=0, ignore=1, notify=2`), non-extensible -> **2 unaligned bits** (`§14.2`, `§11.5.7.1`).
   - `value`: Open Type length determinant -> **6 zero pad bits** to reach next octet boundary, then 1+ length octets, then inner IE octets!
   - Thus every `ProtocolIE-Field` in S1AP starts on an octet boundary and has the signature layout: `[id: 2B] [crit: 2b][pad: 6b] [open_len: 1..2B] [open_val: NB]`.
3. **Empty Variable-Length `OCTET STRING` / `BIT STRING` (`§11.9.3.3 Note 2`)**:
   - `OCTET STRING (SIZE(0..10))` with length `0` at bit offset 3: emits 4-bit length `0000` (cursor now at bit 7) and **DOES NOT PAD** the remaining 1 bit!
   - `OCTET STRING (SIZE(0..10))` with length `1` at bit offset 3: emits 4-bit length `0001` (bit 7), pads **1 zero bit** to bit 8, emits 1 octet!
4. **S1AP `ExtensionAdditionGroup` inside `ProtocolExtensionContainer` or extensible `SEQUENCE`**:
   - Remember `§19.9`: if an extensible `SEQUENCE` has an extension addition present, the `7-bit normally small length + n-bit bitmap` is unaligned, THEN the Open Type length determinant of the first present extension addition aligns to the next octet boundary!
5. **`BIT STRING (SIZE (20))` (`ENB-ID`) & `BIT STRING (SIZE (28))` (`CellIdentity`)**:
   - Aligns BEFORE the bits (`ub > 16`, `§16.10`), does NOT pad AFTER the bits — cursor ends at `bit 4` of the last partial octet!

---

## 8. Worked Bit-Level APER Examples

### Example 1: S1AP-Style `S1AP-PDU` -> `InitiatingMessage` with 1 `ProtocolIE-Field`

```asn1
S1AP-PDU ::= CHOICE {
    initiatingMessage   InitiatingMessage,
    successfulOutcome   SuccessfulOutcome,
    unsuccessfulOutcome UnsuccessfulOutcome,
    ...
}
ProcedureCode ::= INTEGER (0..255)
Criticality   ::= ENUMERATED { reject(0), ignore(1), notify(2) }
ProtocolIE-ID ::= INTEGER (0..65535)
InitiatingMessage ::= SEQUENCE {
    procedureCode ProcedureCode,
    criticality   Criticality,
    value         OPEN-TYPE   -- e.g. S1SetupRequest
}
S1SetupRequest ::= SEQUENCE {
    protocolIEs SEQUENCE (SIZE(0..65535)) OF ProtocolIE-Field,
    ...
}
ProtocolIE-Field ::= SEQUENCE {
    id          ProtocolIE-ID,
    criticality Criticality,
    value       OPEN-TYPE     -- e.g. MME-Name ::= PrintableString (SIZE(1..150, ...)) or ENB-ID (BIT STRING SIZE(20))
}
```

Encode `S1AP-PDU = initiatingMessage { procedureCode 17, criticality reject(0), value S1SetupRequest { protocolIEs { { id 59, criticality reject(0), value BIT STRING (SIZE(20)) '12345'H } } } }`:

1. **Innermost IE value (`BIT STRING (SIZE(20))` = `'12345'H`, outermost inside Open Type)**:
   - `ub == lb == 20 > 16` (`§16.10`): at bit 0 (already aligned), emit 20 bits `00010010 00110100 0101`.
   - Complete encoding (`§11.1.4`): pad 4 trailing zero bits -> **3 octets**: `12 34 50`.
2. **`S1SetupRequest` (outermost inside `InitiatingMessage.value` Open Type)**:
   - `S1SetupRequest` ext bit (`§19.1`): `0` (1 bit, bit 0).
   - `protocolIEs` count (`SIZE(0..65535)` -> `range = 65536`, `§20.6`, `§11.5.7.3`):
     - Requires octet alignment! Pad **7 zero bits** (`0000000`, bits 1..7) -> octet 0 = `0x00`.
     - Emit count `1` in 2 octets: `00 01` (octets 1..2).
   - `protocolIEs[0]`:
     - `id = 59` (`range = 65536`, aligned 2 octets, `§11.5.7.3`): `00 3B` (octets 3..4).
     - `criticality = reject` (index 0, `range = 3` -> 2 unaligned bits, `§14.2`): `00` (bits 0..1 of octet 5).
     - `value` Open Type (`§11.2.2`): length determinant (`3 <= 127`, `§11.9.3.6`) requires octet alignment -> pad **6 zero bits** (`000000`, bits 2..7 of octet 5 -> `0x00`), emit length `03` (octet 6), emit payload `12 34 50` (octets 7..9).
   - Complete encoding of `S1SetupRequest` = **10 octets**: `00 00 01 00 3B 00 03 12 34 50`.
3. **Outer `S1AP-PDU`**:
   - `S1AP-PDU` ext bit (`§23.5`): `0` (bit 0).
   - `S1AP-PDU` choice index (`initiatingMessage` = 0, `N_root = 3` -> 2 unaligned bits, `§23.7`): `00` (bits 1..2).
   - `procedureCode = 17` (`range = 256` -> **octet-aligned 1 octet**, `§11.5.7.2`): pad **5 zero bits** (`00000`, bits 3..7 -> octet 0 = `0x00`), emit `11` (octet 1).
   - `criticality = reject` (2 unaligned bits): `00` (bits 0..1 of octet 2).
   - `value` Open Type (`§11.2.2`): length determinant (`10 <= 127`) requires octet alignment -> pad **6 zero bits** (octet 2 = `0x00`), emit length `0A` (octet 3), emit payload `00 00 01 00 3B 00 03 12 34 50` (octets 4..13).
4. **Final APER Hex (14 octets)**:
   ```text
   00 11 00 0A 00 00 01 00 3B 00 03 12 34 50
   ```

### Example 2: `SEQUENCE` with Constrained Integer (`range > 65536`), `SIZE(2)` `OCTET STRING`, and Extension Addition

```asn1
Demo ::= SEQUENCE {
    flag  BOOLEAN,
    big   INTEGER (0..1000000),      -- span=1000000 (0xF4240) -> max_octets=3 -> len in 1..3 (2b)
    tac   OCTET STRING (SIZE(2)),    -- ub==lb==2 -> UNALIGNED 16 bits! (§17.6)
    ...,
    ext1  ENUMERATED { a(0), b(1), c(2) } OPTIONAL
}
```

Encode `{ flag TRUE, big 256, tac 'ABCD'H, ext1 b }`:
- `ext_bit = 1` (1 bit, bit 0) -> `1`
- `flag = TRUE` (1 bit, bit 1) -> `1`
- `big = 256`: `v = 256 = 0x0100` (`len = 2` octets). `len - 1 = 1` in 2 unaligned bits (`§13.2.6 a)`) -> `01` (bits 2..3). Value `0x0100` is octet-aligned (`§11.5.7.4`) -> pad **4 zero bits** (`0000`, bits 4..7 -> octet 0 = `1101_0000 = 0xD0`), then `01 00` (octets 1..2).
- `tac = 'ABCD'H` (`§17.6`, unaligned 16 bits, currently at bit 0 of octet 3): `AB CD` (octets 3..4).
- Extension additions (`§19.7–§19.9`):
  - `n = 1` normally small length (`§11.9.3.4`): `0_000000` (7 bits, bits 0..6 of octet 5).
  - Extension bitmap (`n = 1` bit, `§19.7`): `1` (bit 7 of octet 5 -> octet 5 = `0x01`).
  - `ext1 = b` (index `1` in 2 bits `01`, complete encoding `§11.1.4` = `01000000 = 0x40`, 1 octet): Open Type length `01` (octet 6, already aligned), payload `40` (octet 7).
- **Final APER Hex (8 octets)**:
  ```text
  D0 01 00 AB CD 01 01 40
  ```
