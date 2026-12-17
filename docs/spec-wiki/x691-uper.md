# ITU-T X.691 — UPER (Unaligned PER) Specification Reference

> **Source Standard**: Rec. ITU-T X.691 (02/2021) | ISO/IEC 8825-2:2021 (E), UNALIGNED variant (`BASIC-PER UNALIGNED` / `CANONICAL-PER UNALIGNED`).
> **Primary `vasn` Target**: 3GPP **LTE RRC (TS 36.331)** & **NR RRC (TS 38.331)** (`codec/vasn-codec-uper`).
> **Shared PER core**: See [`x691-per-common.md`](./x691-per-common.md) for PER-visible constraints (`§10.3`), canonical ordering (`§10.2`), fragmentation (`§11.9.3.8`), and extension mechanics.

---

## 1. UPER Bit-Packing Model (`§7.7`, `§11.1.3`)

- **Zero internal alignment (`§7.7`, `§11.1.3`)**: Every field in the field-list is concatenated bit-for-bit with **NO padding bits ever inserted** between fields — not before 2-octet integers, not before `OCTET STRING`, not before `BIT STRING`, not before length determinants, not before Open Type wrappers!
- **Only two places padding can EVER appear**:
  1. **Outermost PDU final padding (`§11.1.3.1`)** (non-`BIT STRING` carrier: radio PDU, `OCTET STRING (CONTAINING ...)`, Open Type):
     - Empty encoding (0 bits) -> replaced by **1 zero octet `0x00`** (8 bits).
     - Non-empty encoding (`k` bits) -> append `(8 - (k % 8)) % 8` zero bits (0..7 bits) to form an octet multiple.
  2. **Outermost PDU inside `BIT STRING` (`§11.1.3.2`)** (e.g. `BIT STRING (CONTAINING T)`):
     - Empty encoding (0 bits) -> replaced by **1 single zero bit `0`** (1 bit, NOT 8!).
     - Non-empty encoding (`k` bits) -> **ZERO trailing padding bits appended** (exact `k` bits!).
  - Note: Inside an **Open Type (`§11.2.1`)**, `§11.1.3.1` applies to the inner value (so the inner value is padded to `>= 1` whole octets), and then the outer length determinant + those `n` octets are concatenated **unaligned** at the current bit cursor!

---

## 2. UPER Constrained Whole Number (`§11.5.6`, `§13.2`)

Given finite `lb <= n <= ub`, `range = ub - lb + 1`, offset `v = n - lb`:

- **`range == 1` (`§11.5.4`)**: **0 bits**.
- **`range >= 2` (`§11.5.6`)**: Encode `v = n - lb` as an unsigned big-endian binary integer (`§11.3`) in **exactly `w = ceil(log2(range))` bits**, regardless of how large `range` is!
  - **Formula**: If `2^m < range <= 2^(m+1)`, then `w = m + 1` bits (`§11.5.6 Note`). Equivalently in Rust:
    ```rust
    // For range >= 2 (i.e. span = ub - lb >= 1):
    // bit_width = (span).bit_length() == 128 - (span as u128).leading_zeros()
    ```
  - **NO 256 / 65536 jumps!** Unlike APER:
    - `INTEGER (0..255)` (`range = 256`): **8 unaligned bits**.
    - `INTEGER (0..256)` (`range = 257`): **9 unaligned bits** (APER uses 16 aligned bits!).
    - `INTEGER (0..65536)` (`range = 65537`): **17 unaligned bits** (APER uses 2b len + align + 1..3 octets!).
    - `INTEGER (0..4294967295)` (`range = 2^32`): **32 unaligned bits** (no length determinant!).
    - `INTEGER (0..10000000000)`: **34 unaligned bits** (no length determinant!).
- **Semi-constrained (`§11.7`) & Unconstrained (`§11.8`) & Extensible `INTEGER` when `ext == 1` (`§13.1`)**:
  - Still use the **indefinite-length case** (`§13.2.6 b)`): unconstrained length determinant (`§11.9.4.2`, 8b/16b/frag, **unaligned**) + minimum-octet unsigned (`§11.3.6`) or 2's-complement (`§11.4.6`) value (**unaligned**).
  - *Sanity check*: Constrained `INTEGER` in UPER **NEVER** enters the indefinite-length case (`§11.5.6` has no 64K ceiling)! Only constrained **length determinants** (`§11.9.4.2`) have the `ub >= 64K` threshold!

---

## 3. UPER Length Determinants (`§11.9.4`)

| Length Regime | Bits Emitted (ALL Unaligned!) | Clause |
| :--- | :--- | :---: |
| Fixed `lb == ub < 65536` | **0 bits** (no length determinant) | `§11.9.1`, `§11.9.4.1` |
| Constrained `ub < 65536`, `lb < ub` | `(n - lb)` in `ceil(log2(ub - lb + 1))` bits (e.g., `SIZE(0..256)` -> **9 bits**; `SIZE(1..1024)` -> **10 bits**!) | `§11.9.4.1` |
| Normally Small Length (`1 <= n <= 64`) | `0` (1b) \|\| `(n - 1)` in 6 bits = **7 bits** | `§11.9.4.2`, `§11.9.3.4` |
| Normally Small Length (`n >= 65`) | `1` (1b) \|\| unconstrained length determinant for `n` (unaligned) | `§11.9.4.2`, `§11.9.3.4` |
| Unconstrained OR `ub >= 65536` (`0 <= n <= 127`) | `0` (1b) \|\| `n` (7b) = **8 unaligned bits** (`lb` ignored!) | `§11.9.4.2`, `§11.9.3.6` |
| Unconstrained OR `ub >= 65536` (`128 <= n <= 16383`) | `10` (2b) \|\| `n` (14b) = **16 unaligned bits** (`lb` ignored!) | `§11.9.4.2`, `§11.9.3.7` |
| Unconstrained OR `ub >= 65536` (`n >= 16384`) | `11` (2b) \|\| `m` (6b, `m=1..4`) = **8 unaligned bits** per `16K*m` fragment + remainder (terminating `00000000` if exact multiple of 16K!) | `§11.9.4.2`, `§11.9.3.8` |

> **WATCH THIS SUBTLETY (`§11.9.4.1` vs `§11.5.6`)**:
> - For an `INTEGER (0..100000)`: `§11.5.6` encodes it directly in **17 bits** (no 64K limit!).
> - For an `OCTET STRING (SIZE (0..100000))`: `ub = 100000 >= 65536`, so `§11.9.4.2` applies! Its length determinant is encoded as **unconstrained** (8b/16b/fragmented), NOT 17 bits!
> - For a fixed `OCTET STRING (SIZE (65536))`: `ub >= 65536`, so `§11.9.1` does NOT omit the length! It fragments via `§11.9.3.8` (`0xC4` + 65536 octets + `0x00`)!

---

## 4. UPER `BIT STRING`, `OCTET STRING`, and Character Strings

### 4.1 `BIT STRING` (`§16`) & `OCTET STRING` (`§17`)

- **NO 16-bit or 2-octet alignment thresholds in UPER!** Those thresholds (`§16.9–§16.10`, `§17.6–§17.7`) only govern APER octet alignment; in UPER, ALL bit/octet strings are unaligned:
  - `ub == 0`: **0 bits**.
  - `lb == ub < 65536` (and not extended): no length determinant; `ub` bits (`BIT STRING`) or `8 * ub` bits (`OCTET STRING`) appended directly at bit cursor.
  - `lb < ub < 65536` (and not extended): `ceil(log2(ub - lb + 1))`-bit length `(n - lb)` + `n` bits (or `8 * n` bits) appended directly at bit cursor.
  - `ub` unset, `ub >= 65536`, or `ext == 1`: unconstrained length determinant (`§11.9.4.2`, unaligned) + payload bits/octets (unaligned, fragmented at `16K*m` units if `n >= 16384`).
- `NamedBitList` (`§16.2–§16.3`): same trailing-zero stripping/padding rule as APER.

### 4.2 Known-Multiplier Restricted Character Strings (`§30.5`)

In UPER, each character uses the **minimal bit-width $b_U$** (`§30.5.2`), NOT rounded to a power of 2!
- Let $N = |\text{effective permitted alphabet}|$.
- $b_U = B = \lceil \log_2 N \rceil$ (smallest integer such that $2^{b_U} \ge N$).
- **Compaction rule (`§30.5.4`)**: If `max_code_point <= 2^{b_U} - 1`, use raw ISO/IEC 646 (or Unicode) value; otherwise map canonically sorted alphabet to `0..N-1`.

| Type (Unconstrained) | $N$ | Code Range | APER $b_A$ | **UPER $b_U$** | $2^{b_U}-1$ | Compacted in UPER? |
| :--- | :---: | :---: | :---: | :---: | :---: | :---: |
| `NumericString` | 11 | `32, 48..57` | 4 | **4** | 15 (`< 57`) | **YES** (`0..10`) |
| `PrintableString` | 74 | `32..122` | 8 | **7** | 127 (`>= 122`) | No (raw 7-bit ASCII) |
| `VisibleString` (`ISO646String`) | 95 | `32..126` | 8 | **7** | 127 (`>= 126`) | No (raw 7-bit ASCII) |
| `IA5String` | 128 | `0..127` | 8 | **7** | 127 (`>= 127`) | No (raw 7-bit ASCII) |
| `BMPString` | BMP (`§41.15`, range `0..65535` per `§30.5.3`) | `0..65535` | 16 | **16** | 65535 | No (raw 16-bit UCS-2) |
| `UniversalString` | $2^{32}$ | `0..2^{32}-1` | 32 | **32** | $2^{32}-1$ | No (raw 32-bit UCS-4) |
| Constrained e.g. `VisibleString (FROM("a".."z"\|"A".."Z"\|"-."))` (`Annex A.2`) | 54 | `45,46,65..90,97..122` | 8 | **6** | 63 (`< 122`) | **YES** (`0..53` in 6 bits!) |
| Constrained e.g. `IA5String (FROM("0".."9"))` | 10 | `48..57` | 4 | **4** | 15 (`< 57`) | **YES** (`'0'=0..'9'=9` in 4 bits!) |

- Non-known-multiplier strings (`UTF8String`, `§30.6`): unconstrained octet length (unaligned) + UTF-8 octets (unaligned).

---

## 5. LTE / NR RRC-Critical UPER Traps Checklist

1. **Deeply Nested Non-Byte-Aligned `SEQUENCE OF` + Constrained Ints (`vasn-simd` target!)**:
   - In LTE/NR RRC (`MeasObjectNR`, `CellGlobalIdList`, `PCI-Range`, `PRB-Id`), `SEQUENCE (SIZE(1..maxNrof...)) OF INTEGER (0..1007)` packs 10-bit integers back-to-back starting at an arbitrary bit offset `0..7` with **no** byte alignment anywhere.
   - `SIZE(1..32)` has `range = 32` -> 5-bit length (`n - 1`), followed immediately by `n` packed elements.
2. **`OCTET STRING (CONTAINING T)` vs `BIT STRING (CONTAINING T)` (`§11.1.3.1` vs `§11.1.3.2`)**:
   - **LTE/NR RRC uses BOTH extensively!** (e.g., `OCTET STRING (CONTAINING HandoverCommand)` vs `BIT STRING (CONTAINING MeasConfig)`).
   - Inside `OCTET STRING (CONTAINING T)`: `T` is encoded to an octet multiple (`>= 1` octet; empty `T` -> `0x00`, `§11.1.3.1`), then emitted as an `OCTET STRING` (length in **octets** + `8*n` unaligned bits).
   - Inside `BIT STRING (CONTAINING T)`: `T` is encoded with **NO trailing octet padding** (and empty `T` -> single bit `0`, `§11.1.3.2`), then emitted as a `BIT STRING` (length in **bits** + exact `k` unaligned bits)!
   - **Common bug**: Padding a `BIT STRING (CONTAINING T)` inner PDU to an octet multiple corrupts the bit length and fails `tshark` conformance!
3. **Extension Addition Groups `[[ ... ]]` in RRC (`§19.9`)**:
   - RRC Rel-15/16/17/18 messages stack many versioned `[[ ... ]]` groups (`SEQUENCE { ..., [[ a T1 OPTIONAL, b T2 OPTIONAL ]], [[ c T3 OPTIONAL ]] }`).
   - Each `[[ ... ]]` group is **ONE** bit in the extension presence bitmap (`§19.7`), encoded as an inner `SEQUENCE` (with its OWN optional bitmap!), then **padded to a whole number of octets (`>= 1` octet)** as an Open Type (`§11.2.1`, `§11.1.3.1`), and prefixed by an **unaligned** 8-bit/16-bit unconstrained octet length determinant (`§11.2.2`, `§11.9.4.2`)!
   - If every `OPTIONAL` field inside a `[[ ... ]]` group is absent, its bit in the outer extension presence bitmap MUST be `0` (`§19.9`) — NEVER emit a `1` bit with an all-zero inner bitmap!
   - Note that the Open Type wrapper's inner padding (`§11.1.3.1`) aligns the **inner encoding's own length** to a multiple of 8 bits, NOT the outer bitstream cursor! The outer bitstream stays completely unaligned!
4. **Empty Outermost PDU Edge Case (`§11.1.3.1`)**:
   - Example: `RRCReestablishmentComplete-v1610-IEs ::= SEQUENCE { nonCriticalExtension SEQUENCE {} OPTIONAL }` when `nonCriticalExtension` is absent is 1 bit (`0` -> padded to `0x00`), whereas a top-level `EmptySeq ::= SEQUENCE {}` produces **0 bits** in its field-list -> `§11.1.3.1` mandates replacing it with **`0x00` (1 octet)**!
   - Even simpler: a `CHOICE` with 1 root alternative whose type is `NULL` produces 0 bits -> outermost encoding MUST be `0x00` (1 octet), NEVER 0 bytes!
5. **`CHOICE` with 1 Root Alternative + Extension Marker (`§23.4`, `§23.5`)**:
   - `CHOICE { c1 CHOICE { ... }, ... }` (ubiquitous in LTE/NR RRC!):
   - Extension bit = `0` (1 bit) + **0 index bits** (`§23.4`, since `N_root == 1`) + `c1` fields directly!
   - If `criticalExtensionsFuture` is outside root (`ext = 1`): `1` (1b) + `0_000000` (7b normally small index 0) + Open Type length & octets!
6. **Trailing Zero Bits & Strict Decoding**:
   - When decoding a complete UPER PDU (`§11.1.3.1`), `0..7` trailing zero pad bits remain at the end of the final octet. Decoders should verify `remaining_bits < 8` (and optionally validate pad bits == 0 in strict mode, while noting some legacy encoders omit zero-check).

---

## 6. Worked Bit-Level UPER Examples

### Example 1: NR RRC-Style `UL-DCCH-Message` Fragment with `[[ ... ]]` Extension Group

```asn1
RRCReconfigurationComplete ::= SEQUENCE {
    rrc-TransactionIdentifier INTEGER (0..3),
    criticalExtensions CHOICE {
        rrcReconfigurationComplete SEQUENCE {
            lateNonCriticalExtension OCTET STRING OPTIONAL,
            nonCriticalExtension     SEQUENCE {
                uplinkTxDirectCurrentList SEQUENCE (SIZE(1..4)) OF INTEGER (0..3299) OPTIONAL,
                ...,
                [[
                    needForGapsInfoNR-r16 BOOLEAN OPTIONAL,
                    otherFlag-r16         INTEGER (0..7) OPTIONAL
                ]]
            } OPTIONAL
        },
        criticalExtensionsFuture SEQUENCE {}
    }
}
```

Encode:
- `rrc-TransactionIdentifier = 2`
- `criticalExtensions = rrcReconfigurationComplete { lateNonCriticalExtension ABSENT, nonCriticalExtension { uplinkTxDirectCurrentList { 100, 3299 }, needForGapsInfoNR-r16 TRUE, otherFlag-r16 ABSENT } }`

Bit-by-bit UPER trace (`.` marks octet boundaries):
1. `rrc-TransactionIdentifier = 2` (`0..3`, `range=4` -> 2b): `10` (bits 0..1)
2. `criticalExtensions` choice index (`N_root=2` -> 1b, alt 0): `0` (bit 2)
3. `rrcReconfigurationComplete` optional bitmap (`lateNonCriticalExtension=0`, `nonCriticalExtension=1` -> 2b): `01` (bits 3..4)
4. `nonCriticalExtension` (`SEQUENCE` with `...`):
   - `ext_bit = 1` (1b, bit 5): `1`
   - root optional bitmap (`uplinkTxDirectCurrentList=1`, 1b, bit 6): `1`
   - `uplinkTxDirectCurrentList` (`SIZE(1..4)` -> `range=4` -> 2b for `n - lb = 2 - 1 = 1`): `0.1` (bit 7 of B0, bit 0 of B1)
     - item `[0] = 100` (`0..3299`, `range=3300`, `ceil(log2(3300)) = 12` bits: `100 = 0x064`): `0000011.00100` (bits 1..7 of B1, bits 0..4 of B2)
     - item `[1] = 3299` (12 bits: `3299 = 0xCE3`): `110.01110001.1` (bits 5..7 of B2, bits 0..7 of B3, bit 0 of B4)
   - Extension additions (`§19.7–§19.9`):
     - `n = 1` group (normally small length `§11.9.3.4`: `0` + 6b `000000` = 7b): `0000000` (bits 1..7 of B4)
     - extension presence bitmap (`n = 1` bit): `1` (bit 0 of B5)
     - Group `[[ needForGapsInfoNR-r16, otherFlag-r16 ]]` encoded as Open Type (`§19.9`, `§11.2`):
       - Inner `SEQUENCE` optional bitmap (`needForGapsInfoNR-r16=1`, `otherFlag-r16=0`): `10` (2b)
       - Inner `needForGapsInfoNR-r16 = TRUE`: `1` (1b)
       - Inner complete encoding (`§11.1.3.1`): `101` + 5 zero pad bits = `10100000` = **`0xA0`** (1 octet!)
       - Outer Open Type unconstrained length = `1` (8 unaligned bits `00000001`): `0000000.1` (bits 1..7 of B5, bit 0 of B6)
       - Outer Open Type payload `0xA0` (8 unaligned bits `10100000`): `1010000.0` (bits 1..7 of B6, bit 0 of B7)
5. Final PDU padding (`§11.1.3.1`): cursor at bit 1 of B7 -> append **7 zero pad bits** `0000000` (bits 1..7 of B7).

Assemble octets:
- B0: `10_0_01_1_1_0` = `0x8E`
- B1: `1_0000011`     = `0x83`
- B2: `00100_110`     = `0x26`
- B3: `01110001`      = `0x71`
- B4: `1_0000000`     = `0x80`
- B5: `1_0000000`     = `0x80`
- B6: `1_1010000`     = `0xD0`
- B7: `0_0000000`     = `0x00`

**Final UPER Hex (8 octets)**: `8E 83 26 71 80 80 D0 00`.

### Example 2: `BIT STRING (CONTAINING T)` vs `OCTET STRING (CONTAINING T)` (`§11.1.3.2` vs `§11.1.3.1`)

```asn1
Inner ::= SEQUENCE { a BOOLEAN, b INTEGER (0..3) }   -- 1 + 2 = 3 bits!
WrapBits   ::= BIT STRING   (CONTAINING Inner)
WrapOctets ::= OCTET STRING (CONTAINING Inner)
```

For `Inner = { a TRUE, b 2 }` -> raw inner bits = `110` (3 bits):
- **`WrapBits` (`BIT STRING (CONTAINING Inner)`)**:
  - `§11.1.3.2`: NO inner octet padding -> inner bit string is **3 bits** `110`.
  - Outer `BIT STRING` unconstrained length = `3` (`00000011`, 8b) + `110` (3b) + 5 final PDU zero pad bits (`00000`) = **`03 C0`** (2 octets).
- **`WrapOctets` (`OCTET STRING (CONTAINING Inner)`)**:
  - `§11.1.3.1`: inner padded to 1 octet -> `11000000` = `0xC0` (1 octet).
  - Outer `OCTET STRING` unconstrained length = `1` (`00000001`, 8b) + `11000000` (8b) = **`01 C0`** (2 octets).
- **Now suppose `InnerEmpty ::= SEQUENCE {}` (0 bits!)**:
  - `BIT STRING (CONTAINING InnerEmpty)`: `§11.1.3.2` replaces empty bit string with **1 bit `0`** -> length = `1` bit (`00000001`) + `0` + 7 PDU pad bits = **`01 00`**.
  - `OCTET STRING (CONTAINING InnerEmpty)`: `§11.1.3.1` replaces empty bit string with **1 octet `0x00`** -> length = `1` octet (`00000001`) + `00000000` = **`01 00`** (same wire bytes here, different decoded bit-length: 1 bit vs 8 bits!).
