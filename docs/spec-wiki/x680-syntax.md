# ITU-T X.680 — ASN.1 Basic Notation & Subtyping Quick-Reference

> **Authority**: Recommendation ITU-T X.680 (02/2021) | ISO/IEC 8824-1:2021 — Edition 6.0, approved 2021-02-13 (DOI `11.1002/1000/14468`, 196 pp.)
> **Local Source**: `.specs/syntax/T-REC-X.680-202102-I.pdf` (`.txt`)
> **Target Consumers**: `vasn-peg`, `vasn-compiler` (Lexer + Phase 1 CST/AST + Phase 2 Semantic Lowering), `vasn-tracer` (ASN.1 Value Notation)
> **Scope Focus**: Full basic notation, tagging/extensibility semantics, and subtype constraints required for 3GPP S1AP (TS 36.413), LTE RRC (TS 36.331), and NR RRC (TS 38.331) under APER/UPER.

---

## 1. Lexical Rules (§11–§12)

### 1.1 Character Set & Whitespace (§11, §12.1)
- **Case sensitivity (§11.6)**: Upper-case and lower-case letters are strictly distinct.
- **Hyphen equivalence (§11.8)**: `HYPHEN-MINUS` (U+002D) and `NON-BREAKING HYPHEN` (U+2011) should be treated as identical in all names (including reserved words).
- **White-space (§12.1.6)**: `HT` (9), `LF` (10), `VT` (11), `FF` (12), `CR` (13), `SPACE` (32), `NO-BREAK SPACE` (U+00A0).
- **Newline (§12.1.6)**: `LF` (10), `VT` (11), `FF` (12), `CR` (13).
- **Separation rule (§12.1.2, §12.1.4–12.1.5)**: Lexical items cannot contain whitespace (except multiline `comment`, `bstring`, `hstring`, `cstring`, `simplestring`, and XML string items). Adjacent items MUST be separated by whitespace or comment if the next item's initial character could extend the current item.

### 1.2 Identifiers & Reference Names (§12.2–§12.5)
| Lexical Item | Clause | Start Char | Body Chars | Constraints |
| :--- | :--- | :--- | :--- | :--- |
| `typereference` | §12.2 | `A–Z` | `A–Z`, `a–z`, `0–9`, `-` | No trailing `-`; no `--`; NOT a reserved word (§12.38). |
| `modulereference` | §12.5 | `A–Z` | Same as `typereference` | Distinguished from `typereference` by grammar context. |
| `identifier` | §12.3 | `a–z` | `A–Z`, `a–z`, `0–9`, `-` | No trailing `-`; no `--`. (Used for fields, enums, named numbers/bits.) |
| `valuereference` | §12.4 | `a–z` | Same as `identifier` | Distinguished from `identifier` by grammar context. |
| `encodingreference` | §12.25 | `A–Z` | `A–Z`, `0–9`, `-` | Like `typereference` with NO lower-case letters (e.g., `TAG`, `PER`, `XER`). |

> **Lexer Trap (Trailing/Double Hyphen)**: `foo--bar` lexes as `identifier("foo")` followed by a `--` comment `bar`! `Foo-` is illegal as a `typereference`. Look ahead when scanning `-`: only consume `-` inside an identifier if followed by `[A-Za-z0-9]` (NOT `-` and NOT non-alnum).

### 1.3 Comments (§12.6)
Two forms, allowed between any non-XML lexical items (§12.6.1–12.6.2):
1. **Line / Inline comment `--` (§12.6.3)**:
   - Begins with `--` and ends at **either** the next `--` on the same line **or** end-of-line (`LF`/`CR`/`VT`/`FF`), whichever comes first!
   - **CRITICAL LEXER TRAP**: `-- foo -- bar` is a comment `-- foo --` followed by live token `bar`! And `----` is an empty comment!
   - Inside `-- ...`, `/*` and `*/` have NO special meaning.
   - Note: In real 3GPP specs, banner lines like `---...---` with an odd/even count of `--` pairs occur frequently; strictly match pairs `--` until EOL!
2. **Block comment `/* ... */` (§12.6.4)**:
   - **NESTABLE!** Each nested `/*` increments nesting depth; comment terminates only when matching `*/` closes all opens.
   - Inside `/* ... */`, `--` has NO special meaning.

### 1.4 Literals (§12.8–§12.14)
- **`number` (§12.8)**: `[0-9]+`, no leading `0` unless single digit `0`. Always decimal.
- **`realnumber` (§12.9)**: Integer part `[0-9]+`, optional `.` + optional fractional digits `[0-9]+`, optional `[eE][+-]?[0-9]+`. Leading digit `0` only allowed if single digit or followed by `.` + fractional part containing at least one non-zero digit.
- **`bstring` (§12.10)**: `' [01 \t\r\n\v\f\u{A0}]* 'B` — whitespace inside is ignored.
- **`hstring` (§12.12)**: `' [0-9A-F \t\r\n\v\f\u{A0}]* 'H` — **UPPER-CASE `A–F` ONLY** in basic notation (lower-case `a–f` is only in `xmlhstring` §12.13.1). Whitespace inside is ignored. Each char = 1 semi-octet (4 bits).
- **`cstring` (§12.14)**: `"..."` — escaped quote is doubled `""` on the same line with no intervening space (§12.14.1). May span multiple lines; **all spacing characters immediately before and after any newline inside a multiline `cstring` are stripped** (and the newline itself is stripped)!

### 1.5 Multi-Character & Single-Character Punctuation (§12.20–§12.24, §12.37)
- Multi-char (no internal whitespace): `::=` (§12.20), `..` (§12.21), `...` (§12.22), `[[` (§12.23), `]]` (§12.24).
  - **Parser Note**: Inside X.681 `WITH SYNTAX`, `[[` and `]]` are treated as two `[` or `]` tokens, NOT version brackets (X.681 §10.5 Note 2).
- Single-char (§12.37): `{` `}` `<` `>` `,` `.` `/` `(` `)` `[` `]` `-` `:` `=` `"` `'` `;` `@` `|` `!` `^` (plus `&` in X.681 §7). Note `^` is listed in §50.1 (`IntersectionMark`).

### 1.6 Reserved Words (§12.38 — Complete 2021 List)
All 91 reserved words (cannot be used as `typereference` or `modulereference`):
```text
ABSENT              ENCODED             INTERSECTION        SEQUENCE
ABSTRACT-SYNTAX     ENCODING-CONTROL    ISO646String        SET
ALL                 END                 MAX                 SETTINGS
APPLICATION         ENUMERATED          MIN                 SIZE
AUTOMATIC           EXCEPT              MINUS-INFINITY      STRING
BEGIN               EXPLICIT            NOT-A-NUMBER        SYNTAX
BIT                 EXPORTS             NULL                T61String
BMPString           EXTENSIBILITY       NumericString       TAGS
BOOLEAN             EXTERNAL            OBJECT              TeletexString
BY                  FALSE               ObjectDescriptor    TIME
CHARACTER           FROM                OCTET               TIME-OF-DAY
CHOICE              GeneralizedTime     OF                  TRUE
CLASS               GeneralString       OID-IRI             TYPE-IDENTIFIER
COMPONENT           GraphicString       OPTIONAL            UNION
COMPONENTS          IA5String           PATTERN             UNIQUE
CONSTRAINED         IDENTIFIER          PDV                 UNIVERSAL
CONTAINING          IMPLICIT            PLUS-INFINITY       UniversalString
DATE                IMPLIED             PRESENT             UTCTime
DATE-TIME           IMPORTS             PrintableString     UTF8String
DEFAULT             INCLUDES            PRIVATE             VideotexString
DEFINITIONS         INSTANCE            REAL                VisibleString
DURATION            INSTRUCTIONS        RELATIVE-OID        WITH
EMBEDDED            INTEGER             RELATIVE-OID-IRI
```
> Note: `SUCCESSORS` and `DESCENDANTS` appear as context keywords in `SelectionOption` (§13.1) and are NOT in §12.38.

---

## 2. Module Header, Exports, Imports & Assignments (§13–§16)

### 2.1 Module Grammar (§13.1)
```ebnf
ModuleDefinition ::=
    ModuleIdentifier DEFINITIONS
    EncodingReferenceDefault TagDefault ExtensionDefault
    "::=" BEGIN ModuleBody EncodingControlSections END

ModuleIdentifier ::= modulereference DefinitiveIdentification
DefinitiveIdentification ::= DefinitiveOID | DefinitiveOIDandIRI | empty
EncodingReferenceDefault ::= encodingreference INSTRUCTIONS | empty
TagDefault ::= EXPLICIT TAGS | IMPLICIT TAGS | AUTOMATIC TAGS | empty
ExtensionDefault ::= EXTENSIBILITY IMPLIED | empty
ModuleBody ::= Exports Imports AssignmentList | empty
```

### 2.2 Module Defaults Semantics (§13.2–§13.5)
- **`TagDefault` (§13.2–13.3)**:
  - Empty defaults to **`EXPLICIT TAGS`**.
  - `AUTOMATIC TAGS` enables automatic context-specific tagging transformation on `SEQUENCE`, `SET`, and `CHOICE` types defined in this module (§25.3, §25.8–25.10, §27.3–27.4, §29.2–29.5).
  - Affects **only** types defined in this module, NEVER imported types (§13.1 Note 4).
  - **3GPP note**: LTE RRC, NR RRC, and S1AP modules overwhelmingly use `DEFINITIONS AUTOMATIC TAGS ::= BEGIN`.
- **`EXTENSIBILITY IMPLIED` (§13.4)**:
  - Equivalent to inserting `...` at the last permitted position of every `ENUMERATED`, `SEQUENCE`, `SET`, and `CHOICE` defined in the module that doesn't already have one.
  - **CRITICAL (§13.4 Note)**: Affects **ONLY types**! Has **NO effect** on Information Object Sets or subtype constraints!
- **`EncodingReferenceDefault` (§13.5)**: Empty defaults to `TAG`.

### 2.3 `EXPORTS` and `IMPORTS` (§13.13–§13.20, §14)
```ebnf
Exports ::= EXPORTS SymbolsExported ";" | EXPORTS ALL ";" | empty
SymbolsExported ::= SymbolList | empty
Imports ::= IMPORTS SymbolsImported ";" | empty
SymbolsImported ::= SymbolsFromModuleList | empty
SymbolsFromModule ::= SymbolList FROM GlobalModuleReference SelectionOption
SelectionOption ::= empty | WITH "SUCCESSORS" | WITH "DESCENDANTS"
GlobalModuleReference ::= modulereference AssignedIdentifier
AssignedIdentifier ::= ObjectIdentifierValue | DefinedValue | empty
Symbol ::= Reference | ParameterizedReference
Reference ::= typereference | valuereference | objectclassreference
            | objectreference | objectsetreference
```
- **Default export (§13.14)**: Omitting `EXPORTS` or writing `EXPORTS ALL;` exports all symbols defined in or uniquely imported by the module. Writing `EXPORTS ;` (empty `SymbolsExported`) exports **nothing** (§13.13(c)).
- **Implicit identifier export/import (§13.15, §13.18)**: Identifiers inside a `NamedNumberList`, `Enumeration`, or `NamedBitList` are implicitly exported/imported with their defining `typereference`.
- **Module resolution (§13.10–13.12)**: When `AssignedIdentifier` (OID) is non-empty, the OID is definitive (even if `modulereference` aliases the module name). `WITH SUCCESSORS` / `WITH DESCENDANTS` select the highest matching OID version (§13.16(f)).
- **Name collisions (§13.20, §14.6)**: If an imported symbol collides with a local assignment or another module's import, it MUST be referenced via `External<X>Reference` (`ModuleName.SymbolName`).
- **Assignment kinds (§13.1, §13.21, §16)**:
  - `TypeAssignment ::= typereference "::=" Type` (§16.1)
  - `ValueAssignment ::= valuereference Type "::=" Value` (§16.2)
  - `ValueSetTypeAssignment ::= typereference Type "::=" ValueSet` (§16.6) — **EXACTLY equivalent** to `typereference "::=" Type "(" ElementSetSpecs ")"` (§16.8)!
  - Plus X.681 (`ObjectClassAssignment`, `ObjectAssignment`, `ObjectSetAssignment`) and X.683 (`ParameterizedAssignment`).
  - All top-level reference names in a module's `AssignmentList` MUST be distinct (§13.21).
  - **Semicolon note (§13.1 Note 5)**: `;` never appears inside `AssignmentList`.

---

## 3. Built-In Types & Semantics (§17–§48)

### 3.1 Universal Tag Quick Table (§8 Table 1, §41 Table 8)
| Tag | Built-in Type | Clause | Tag | Built-in Type | Clause |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `UNIVERSAL 1` | `BOOLEAN` | §18.2 | `UNIVERSAL 16` | `SEQUENCE` / `SEQUENCE OF` | §25.17, §26.2 |
| `UNIVERSAL 2` | `INTEGER` | §19.8 | `UNIVERSAL 17` | `SET` / `SET OF` | §27.5, §28.2 |
| `UNIVERSAL 3` | `BIT STRING` | §22.8 | `UNIVERSAL 18` | `NumericString` | §41 Table 8 |
| `UNIVERSAL 4` | `OCTET STRING` | §23.2 | `UNIVERSAL 19` | `PrintableString` | §41 Table 8 |
| `UNIVERSAL 5` | `NULL` | §24.2 | `UNIVERSAL 20` | `TeletexString` (`T61String`) | §41 Table 8 |
| `UNIVERSAL 6` | `OBJECT IDENTIFIER` | §32.2 | `UNIVERSAL 21` | `VideotexString` | §41 Table 8 |
| `UNIVERSAL 7` | `ObjectDescriptor` | §48 | `UNIVERSAL 22` | `IA5String` | §41 Table 8 |
| `UNIVERSAL 8` | `EXTERNAL` / `INSTANCE OF` | §37, X.681 C.4 | `UNIVERSAL 23–24` | `UTCTime` / `GeneralizedTime` | §46–§47 |
| `UNIVERSAL 9` | `REAL` | §21.2 | `UNIVERSAL 25` | `GraphicString` | §41 Table 8 |
| `UNIVERSAL 10` | `ENUMERATED` | §20.7 | `UNIVERSAL 26` | `VisibleString` (`ISO646String`) | §41 Table 8 |
| `UNIVERSAL 11` | `EMBEDDED PDV` | §36 | `UNIVERSAL 27` | `GeneralString` | §41 Table 8 |
| `UNIVERSAL 12` | `UTF8String` | §41 Table 8 | `UNIVERSAL 28` | `UniversalString` | §41 Table 8 |
| `UNIVERSAL 13` | `RELATIVE-OID` | §33 | `UNIVERSAL 30` | `BMPString` | §41 Table 8 |

- **Canonical Tag Order (§8.6)**: `UNIVERSAL` < `APPLICATION` < `context-specific` < `PRIVATE`; ascending `ClassNumber` within each class. Used by PER to order `SET` components and `CHOICE` root alternatives (when canonically ordered in X.691)!

### 3.2 Primitive Types
- **`BOOLEAN` (§18)**: Values `TRUE` | `FALSE`.
- **`INTEGER` (§19)**:
  ```ebnf
  IntegerType ::= INTEGER | INTEGER "{" NamedNumberList "}"
  NamedNumber ::= identifier "(" SignedNumber ")" | identifier "(" DefinedValue ")"
  SignedNumber ::= number | "-" number
  ```
  - `-0` is ILLEGAL (§19.2).
  - `NamedNumberList` does **NOT** restrict the value set of the integer type — it only gives names to distinguished values for value notation (§19.3). All identifiers and all values must be distinct (§19.5–19.6); order is insignificant (§19.7).
  - **Scoping (§19.4 Note, §19.12)**: Inside `NamedNumber`, `DefinedValue` resolves in outer module scope (cannot reference a sibling `NamedNumber`). Inside `IntegerValue`, a `NamedNumber` identifier shadows any module `valuereference` of the same name.
- **`ENUMERATED` (§20)**:
  ```ebnf
  EnumeratedType ::= ENUMERATED "{" Enumerations "}"
  Enumerations ::= RootEnumeration
                 | RootEnumeration "," "..." ExceptionSpec
                 | RootEnumeration "," "..." ExceptionSpec "," AdditionalEnumeration
  Enumeration ::= EnumerationItem | EnumerationItem "," Enumeration
  EnumerationItem ::= identifier | NamedNumber
  ```
  - **Root auto-numbering (§20.3)**: Bare `identifier` items in `RootEnumeration` are assigned successive integers starting at `0`, **skipping** any values explicitly claimed by `NamedNumber` items in the root! Root `NamedNumber` values need NOT be ordered or contiguous (§20.1 Note 2).
  - **Extension numbering (§20.4–20.6 — STRICT!)**:
    - Every item in `AdditionalEnumeration` MUST have a value **strictly greater** than all preceding `AdditionalEnumeration` items (§20.4) and distinct from all root items (§20.5).
    - A bare `identifier` in `AdditionalEnumeration` gets the smallest integer not used in `RootEnumeration` AND greater than all preceding `AdditionalEnumeration` items (§20.6).
    - Example (§20.6): `ENUMERATED { a, z(25), ..., d }` assigns `a=0`, `z=25`, `d=1`! `ENUMERATED { a, b(3), ..., c(1) }` is valid (`c=1`).
  - **PER Compiler Note**: In X.691 PER, `RootEnumeration` items are sorted in **ascending numeric value order** to assign root indices `0..N-1`, whereas `AdditionalEnumeration` items keep their **textual/ascending order** (guaranteed ascending by §20.4) for extension indices `0, 1, ...`!
- **`REAL` (§21)**: Special values `PLUS-INFINITY`, `MINUS-INFINITY`, `NOT-A-NUMBER`, `+0`, `-0`, and `M * B^E` (`B ∈ {2, 10}`, associated type `SEQUENCE { mantissa INTEGER, base INTEGER (2|10), exponent INTEGER }` §21.5).
- **`BIT STRING` (§22)**:
  ```ebnf
  BitStringType ::= BIT STRING | BIT STRING "{" NamedBitList "}"
  NamedBit ::= identifier "(" number ")" | identifier "(" DefinedValue ")"
  ```
  - Leading bit = index `0` (leftmost bit in `bstring` / MSB of leftmost hex digit in `hstring`, §22.2, §22.4, §22.16–22.17).
  - `NamedBitList` does NOT restrict abstract values (§22.6), **HOWEVER (§22.7)**: when a `NamedBitList` is present, encoding rules (including PER!) are free to add or strip arbitrary trailing `0` bits! `vasn-compiler` MUST record a `has_named_bits: bool` flag in `vasn-ir` because X.691 PER strips trailing zeros on `NamedBitList` bitstrings when unconstrained/variable-size.
  - `hstring` value notation is only valid if bit length is a multiple of 4 (§22.18).
- **`OCTET STRING` (§23)**: `OCTET STRING`. Leftmost bit of `bstring` = MSB of first octet; non-multiple-of-8 `bstring` is right-padded with `0` bits (§23.6); odd-length `hstring` is right-padded with a `0` nibble (§23.8).
- **`NULL` (§24)**: Single abstract value `NULL`.
- **`OBJECT IDENTIFIER` (§32)**: At least 2 arcs (§32.11). Value `{ ObjIdComponents+ }` or `{ DefinedValue ObjIdComponents+ }` where `ObjIdComponents` is `NameForm` (X.660 well-known names like `itu-t(0)`, `iso(1)`, `joint-iso-itu-t(2)`), `NumberForm`, `NameAndNumberForm` `id(n)`, or `DefinedValue` (`RELATIVE-OID`).

### 3.3 Constructed Types: `SEQUENCE`, `SET`, `SEQUENCE OF`, `SET OF`, `CHOICE`

#### `SEQUENCE` (§25) & `SET` (§27)
```ebnf
SequenceType ::= SEQUENCE "{" "}"
               | SEQUENCE "{" ExtensionAndException OptionalExtensionMarker "}"
               | SEQUENCE "{" ComponentTypeLists "}"
ExtensionAndException ::= "..." | "..." ExceptionSpec
OptionalExtensionMarker ::= "," "..." | empty
ExtensionEndMarker ::= "," "..."

ComponentTypeLists ::=
    RootComponentTypeList
  | RootComponentTypeList "," ExtensionAndException ExtensionAdditions OptionalExtensionMarker
  | RootComponentTypeList "," ExtensionAndException ExtensionAdditions ExtensionEndMarker "," RootComponentTypeList
  | ExtensionAndException ExtensionAdditions ExtensionEndMarker "," RootComponentTypeList
  | ExtensionAndException ExtensionAdditions OptionalExtensionMarker

ExtensionAdditions ::= "," ExtensionAdditionList | empty
ExtensionAddition ::= ComponentType | ExtensionAdditionGroup
ExtensionAdditionGroup ::= "[[" VersionNumber ComponentTypeList "]]"
VersionNumber ::= empty | number ":"

ComponentType ::= NamedType
                | NamedType OPTIONAL
                | NamedType DEFAULT Value
                | COMPONENTS OF Type
NamedType ::= identifier Type
```
> **CRITICAL 3GPP/RRC FEATURE — Trailing Root & Extension Addition Groups**:
> 1. **Double ellipsis (§25.1 alt 3 & 4)**: `SEQUENCE { r1, ..., e1, [[ v2a, v2b ]], ..., r2 }` has `r1` AND `r2` BOTH in the **Extension Root**! `r2` is encoded right after `r1` (before extensions) in PER!
> 2. **`ExtensionAdditionGroup` `[[ ... ]]` (§25.13, §25.15–25.16)**:
>    - Extremely common in LTE RRC / NR RRC (`[[ ... ]]` version groups for Release 9/10/11/15/16/17!).
>    - The entire group is **1 bit** in the PER extension-addition presence bitmap (NOT 1 bit per inner field).
>    - If the group is present, all non-`OPTIONAL`/non-`DEFAULT` components inside the group MUST be present; inner `OPTIONAL`/`DEFAULT` components get their own mini-preamble inside the group's open-type wrapper.
>    - `VersionNumber` (`2:`, `3:`, ...) must be `>= 2`, strictly increasing within an insertion point, and if used anywhere in a module, must be used on ALL extension groups in that module (§25.16).
> 3. **`COMPONENTS OF Type` (§25.5, §27.2)**:
>    - Copies ONLY the `RootComponentTypeList` of the referenced `SEQUENCE` (for `SEQUENCE`) or `SET` (for `SET`).
>    - **Ignores** any extension marker, extension additions, and subtype constraints on the referenced type!
>    - Expansion occurs **after** deciding whether automatic tagging applies to the enclosing `ComponentTypeLists`, and **before** assigning automatic tags (§25.4, §25.8).
> 4. **Automatic Tagging (§25.3, §25.8–25.10, §27.4, §31.2.7)**:
>    - Triggered iff module has `AUTOMATIC TAGS` AND **zero** components in `ComponentTypeLists` (before `COMPONENTS OF` expansion) are textually tagged (`[n]`).
>    - Assigns context-specific `[0]`, `[1]`, `[2]`, ... sequentially across `RootComponentTypeList` and continuing across `ExtensionAdditionList`.
>    - Tag mode is **`IMPLICIT`** EXCEPT when the component's `Type` is an untagged `CHOICE`, untagged open type (`ObjectClassFieldType` of type/variable-type field), or untagged X.683 `DummyReference`, in which case it is **`EXPLICIT`** (§31.2.7(c))!
> 5. **Distinct-tag rules (§25.6–25.7, §27.3, §52.7)**:
>    - In `SEQUENCE`: consecutive `OPTIONAL`/`DEFAULT` components plus the immediately following mandatory component must have distinct tags (automatically satisfied under `AUTOMATIC TAGS`).
>    - In `SET`: ALL components must have distinct tags; each new extension addition must have a canonically greater tag than prior extension additions (§27.3).
>    - Conceptually-added element at every extension insertion point checks unambiguous tag attribution (§52.7).
> 6. **Distinct identifiers (§25.14)**: All `NamedType` identifiers (including after `COMPONENTS OF`) in a `SEQUENCE`/`SET` must be distinct.

#### `SEQUENCE OF` (§26) & `SET OF` (§28)
```ebnf
SequenceOfType ::= SEQUENCE OF Type | SEQUENCE OF NamedType
SetOfType      ::= SET OF Type      | SET OF NamedType
```
- **CRITICAL PRECEDENCE RULE (§49.2 & §49.5)**:
  - `SEQUENCE OF VisibleString (SIZE(1..64))` constrains **`VisibleString`**, NOT `SEQUENCE OF`!
  - To constrain the list length itself, ASN.1 uses `TypeWithConstraint` (§49.5):
    - `SEQUENCE (SIZE(1..max)) OF Type` (or `SEQUENCE SIZE(1..max) OF Type` — bare `SizeConstraint` without outer parens is legal for historical reasons!)
    - `SET (SIZE(1..max)) OF Type` / `SET SIZE(1..max) OF Type`
  - **PEG Grammar Note**: In `vasn-peg`, try `TypeWithConstraint` (`SEQUENCE (Constraint | SizeConstraint) OF ...`) BEFORE `SequenceOfType` and `SequenceType`!

#### `CHOICE` (§29)
```ebnf
ChoiceType ::= CHOICE "{" AlternativeTypeLists "}"
AlternativeTypeLists ::=
    RootAlternativeTypeList
  | RootAlternativeTypeList "," ExtensionAndException ExtensionAdditionAlternatives OptionalExtensionMarker
ExtensionAdditionAlternative ::= ExtensionAdditionAlternativesGroup | NamedType
ExtensionAdditionAlternativesGroup ::= "[[" VersionNumber AlternativeTypeList "]]"
```
- No single universal tag — inherits the tag of the chosen alternative (§29.8).
- Cannot be `IMPLICIT`-tagged (§31.2.9); under `AUTOMATIC TAGS`, context-specific tags `[0]`, `[1]`, ... are assigned across root then extensions (§29.2–29.5).
- All alternative `identifier`s must be distinct (§29.10). All alternatives must have distinct tags (§29.3, §29.9).
- `ExtensionAdditionAlternatives` must be added in canonically increasing tag order (§29.7).

#### Selection Type (§30) & Prefixed/Tagged Type (§31)
- `SelectionType ::= identifier "<" Type` (§30.1): selects the type of alternative `identifier` from `CHOICE` type `Type` (ignoring constraints on `Type`, §30.2, §49.3).
- `TaggedType ::= Tag (IMPLICIT | EXPLICIT)? Type`, `Tag ::= "[" (encodingreference ":")? (UNIVERSAL | APPLICATION | PRIVATE)? ClassNumber "]"` (§31.2.1).
- `EncodingPrefixedType ::= "[" EncodingReference EncodingInstruction "]" Type` (§31.3.1 — e.g., `[XER:ATTRIBUTE]`).

### 3.4 Restricted Character Strings & Canonical Alphabets (§40–§41, §43)
| Type | U-Tag | Alphabet Size | Canonical Order (§43) | PER Known-Multiplier? |
| :--- | :--- | :--- | :--- | :--- |
| `NumericString` | 18 | **11** | `SPACE`, `'0'..'9'` (§41 Table 9, §43.5) | Yes (4 bits/char) |
| `PrintableString` | 19 | **74** | `SPACE`, `'`, `(`, `)`, `+`, `,`, `-`, `.`, `/`, `0..9`, `:`, `=`, `?`, `A..Z`, `a..z` (§41 Table 10, §43.6) | Yes (7 bits/char) |
| `VisibleString` / `ISO646String` | 26 | **95** | ASCII `0x20..0x7E` (code − 32, §43.7) | Yes (7 bits/char) |
| `IA5String` | 22 | **128** | ASCII `0x00..0x7F` (§43.8) | Yes (7 bits/char) |
| `BMPString` | 30 | BMP (`§41.15`, code range `0..65535` per X.691 `§30.5.3`) | ISO/IEC 10646 32-bit code (`§41.15`, `§43.3`) | Yes (16 bits/char) |
| `UniversalString` | 28 | UCS-4 | ISO/IEC 10646 32-bit code (§41.6, §43.3) | Yes (32 bits/char) |
| `UTF8String` | 12 | All Unicode | ISO/IEC 10646 32-bit code (§41.16, §43.3) | No (UTF-8 octets) |
| `TeletexString`/`T61String`, `VideotexString`, `GraphicString`, `GeneralString` | 20, 21, 25, 27 | Legacy ISO 2022 | Not canonically ordered in §43 | No |

---

## 4. Subtype Constraints, Set Algebra & Extensibility (§49–§53)

### 4.1 Constraint Grammar & Set Algebra (§49.6, §50.1–§50.6)
```ebnf
ConstrainedType ::= Type Constraint | TypeWithConstraint
Constraint      ::= "(" ConstraintSpec ExceptionSpec ")"
ConstraintSpec  ::= SubtypeConstraint | GeneralConstraint   -- GeneralConstraint in X.682
SubtypeConstraint ::= ElementSetSpecs

ElementSetSpecs ::= RootElementSetSpec
                  | RootElementSetSpec "," "..."
                  | RootElementSetSpec "," "..." "," AdditionalElementSetSpec
ElementSetSpec  ::= Unions | ALL Exclusions
Unions          ::= Intersections | Unions ("|" | UNION) Intersections
Intersections   ::= IntersectionElements | Intersections ("^" | INTERSECTION) IntersectionElements
IntersectionElements ::= Elements | Elements Exclusions
Exclusions      ::= EXCEPT Elements
Elements        ::= SubtypeElements | ObjectSetElements | "(" ElementSetSpec ")"
```
- **Operator Precedence (§50.1 Note 2)**: `EXCEPT` (highest) > `^` / `INTERSECTION` > `|` / `UNION` (lowest).
- **Non-chaining of `EXCEPT` (§50.1 Note 4)**: `A EXCEPT B EXCEPT C` is **ILLEGAL**; requires parens `((A EXCEPT B) EXCEPT C)` or `(A EXCEPT (B | C))`.
- **`ALL EXCEPT` (§50.1 Note 2, §50.3)**: Cannot be mixed with `|` or `^` without parens `(ALL EXCEPT x)`. Forbidden when the governor is an Information Object Class (§50.3).
- **Non-empty requirement (§49.7)**: Every `SubtypeConstraint` must select at least 1 value.

### 4.2 Subtype Elements (§51)
| SubtypeElement | Clause | Grammar | Applicable Types (Table 11) |
| :--- | :--- | :--- | :--- |
| `SingleValue` | §51.2 | `Value` | All types except open type |
| `ContainedSubtype` | §51.3 | `INCLUDES? Type` (`INCLUDES` mandatory for `NULL` §51.3.1) | Most types (not `EXTERNAL`, `EMBEDDED PDV`, `CHARACTER STRING`, open type) |
| `ValueRange` | §51.4 | `LowerEndpoint ".." UpperEndpoint`<br>`LowerEndpoint ::= (Value \| MIN) "<"?`<br>`UpperEndpoint ::= "<"? (Value \| MAX)` | `INTEGER`, `REAL`, and `PermittedAlphabet` of `NumericString`, `PrintableString`, `VisibleString`, `IA5String`, `BMPString`, `UniversalString`, `UTF8String` (endpoints must have size 1) |
| `SizeConstraint` | §51.5 | `SIZE Constraint` (parent type is `INTEGER (0..MAX)`) | `BIT STRING` (bits), `OCTET STRING` (octets), CharString (chars — NOT octets!), `SEQUENCE OF`/`SET OF` (elements) |
| `TypeConstraint` | §51.6 | `Type` | Open type ONLY |
| `PermittedAlphabet` | §51.7 | `FROM Constraint` (`SingleValue`, `ContainedSubtype`, `ValueRange`, `SizeConstraint` only) | Restricted character strings |
| `InnerTypeConstraints` | §51.8 | `WITH COMPONENT Constraint`<br>`WITH COMPONENTS "{" ("..." ",")? NamedConstraint,+ "}"`<br>`NamedConstraint ::= identifier Constraint? (PRESENT \| ABSENT \| OPTIONAL)?` | `WITH COMPONENT`: `SEQUENCE OF`/`SET OF`<br>`WITH COMPONENTS`: `SEQUENCE`/`SET`/`CHOICE`/`REAL`/`EXTERNAL`/`EMBEDDED PDV`/`INSTANCE OF`/`CHARACTER STRING` |
| `PatternConstraint` | §51.9 | `PATTERN Value` (ASN.1 regex, Annex A) | Restricted character strings (not PER-visible!) |

#### `WITH COMPONENTS` Critical Semantics (§51.8.5–51.8.10)
- **Full specification** `{ a ..., b ... }` (no leading `...`):
  - Any unlisted `OPTIONAL` component (or unlisted `CHOICE` alternative) is **implicitly constrained `ABSENT`** (§51.8.7)!
  - Any listed `OPTIONAL` component with empty presence keyword is **implicitly constrained `PRESENT`** (§51.8.10.3(a))!
- **Partial specification** `{ ..., a ..., b ... }`:
  - No implied constraints on unlisted components; empty presence keyword imposes no presence constraint (§51.8.7, §51.8.10.3(b)).
- For `SEQUENCE`, `NamedConstraint`s MUST appear in component declaration order (§51.8.6).
- For `CHOICE`, at most one alternative may be marked `PRESENT` (§51.8.10.2).

### 4.3 Constraint Extensibility & Serial Constraint Rules (§50.4–50.11, §52)
**CRITICAL FOR COMPILER & PER CODEGEN**:
1. **When is a constraint extensible? (§50.4)**:
   - Outer `ElementSetSpecs` has `, ...`; OR
   - In a `Union` / `Intersection`, at least one operand is extensible; OR
   - In `A EXCEPT B`, `A` is extensible; OR
   - In `FROM (extensible_constraint)` (§51.7.4).
   - Root values = set algebra on root values only; Extension additions = set algebra on (root ∪ ext) minus root (§50.5).
2. **`ContainedSubtype` STRIPS extensibility (§51.3.3, §52.4)**:
   ```asn1
   A ::= INTEGER (0..10, ..., 12)   -- extensible
   B ::= INTEGER (A)                -- INEXTENSIBLE, root = 0..10 ONLY (12 dropped!)
   C ::= INTEGER (A, ...)           -- extensible, root = 0..10
   ```
3. **Serial subtype constraints STRIP extensibility (§50.11, §52.5)**:
   ```asn1
   A ::= INTEGER (0..10, ..., 73..80) -- extensible
   B ::= A (2..5)                     -- INEXTENSIBLE! (2..5) applied to root of A
   Bad ::= A (73)                     -- ILLEGAL! 73 is not in A's extension root
   ```
   > Exception (§50.11 Note): Applying a X.682 `GeneralConstraint` (e.g., table constraint) does NOT affect extensibility! And `WITH COMPONENTS` does NOT strip extensibility of an extensible `SEQUENCE`/`SET`/`CHOICE` (§52.6 Note).
4. **Exception Identifier (§53)**:
   - `ExceptionSpec ::= "!" (SignedNumber | DefinedValue | Type ":" Value) | empty` (§53.4).
   - Valid only with an extension marker, `DummyReference`, or `UserDefinedConstraint` (§49.6). Ignored in set arithmetic (§53.6); outermost wins on stacked constraints (§53.5).

---

## 5. ASN.1 Value Notation Reference (for `vasn-tracer`)

| Type | Basic Value Notation (`Value`) | Clause | Example |
| :--- | :--- | :--- | :--- |
| `BOOLEAN` | `TRUE` \| `FALSE` | §18.3 | `TRUE` |
| `INTEGER` | `SignedNumber` \| `identifier` (from `NamedNumberList`) | §19.9 | `-42`, `maxVal` |
| `ENUMERATED` | `identifier` | §20.8 | `reject` |
| `REAL` | `[-]realnumber` \| `PLUS-INFINITY` \| `MINUS-INFINITY` \| `NOT-A-NUMBER` \| `{ mantissa m, base b, exponent e }` | §21.6 | `3.14`, `{ mantissa 1, base 2, exponent -3 }` |
| `BIT STRING` | `bstring` \| `hstring` \| `{ id1, id2 }` \| `{}` \| `CONTAINING Value` | §22.9 | `'10110'B`, `'A98A'H`, `{ bit0, bit3 }` |
| `OCTET STRING` | `bstring` \| `hstring` \| `CONTAINING Value` | §23.3 | `'0A1B2C'H`, `CONTAINING { ... }` |
| `NULL` | `NULL` | §24.3 | `NULL` |
| `OBJECT IDENTIFIER` | `{ ObjIdComponents+ }` | §32.3 | `{ itu-t(0) identified-organization(4) etsi(0) 1 }` |
| `SEQUENCE` / `SET` | `{ id1 val1, id2 val2 }` \| `{}` (order fixed for `SEQUENCE` §25.20, arbitrary for `SET` §27.9 Note) | §25.18, §27.7 | `{ id 0, criticality reject, value ... }` |
| `SEQUENCE OF` / `SET OF` | `{ val1, val2 }` \| `{ id val1, id val2 }` (when `NamedType` used §26.12) \| `{}` | §26.3, §28.3 | `{ 1, 2, 3 }` |
| `CHOICE` | `identifier ":" Value` | §29.11 | `initiatingMessage : { ... }` |
| CharString | `cstring` \| `{ CharsDefn,+ }` \| `{ g, p, r, c }` \| `{ col, row }` | §41.8 | `"3GPP"`, `{ "a", {0, 0, 0, 10}, "b" }` |
| Open Type | `Type ":" Value` | X.681 §14.6 | `S1SetupRequest : { protocolIEs { ... } }` |

---

## 6. `vasn-peg` Parser & 3GPP Pitfalls Checklist

1. **`SEQUENCE` lookahead**: Distinguish `SEQUENCE { ... }`, `SEQUENCE OF ...`, `SEQUENCE (Constraint) OF ...`, and `SEQUENCE SIZE(...) OF ...` using LL(1)/LL(2) lookahead after `SEQUENCE`/`SET` before committing (`cut`).
2. **Stacked constraints (`Type Constraint*`)**: `ConstrainedType ::= Type Constraint` is left-recursive (§49.1); rewrite iteratively in PEG as `BaseType Constraint*` (e.g., `OCTET STRING (SIZE(1..16)) (CONTAINING ...)` — though §11.3 of X.682 forbids stacking on `CONTAINING`, general types routinely stack `(FROM (...)) (SIZE (...))`).
3. **`SizeConstraint` without outer parens in `TypeWithConstraint`**: Both `SEQUENCE (SIZE(1..8)) OF Foo` and `SEQUENCE SIZE(1..8) OF Foo` are valid (§49.5) and BOTH appear in 3GPP S1AP/RRC!
4. **ValueSetTypeAssignment vs ValueAssignment**: `Foo Bar ::= { ... }` (uppercase `Foo`) is a `ValueSetTypeAssignment` (§16.6) OR `ObjectSetAssignment` (X.681 §12.1, when `Bar` is an `objectclassreference`)! Lowercase `foo Bar ::= ...` is a `ValueAssignment` (§16.2) OR `ObjectAssignment` (X.681 §11.1). Because `objectclassreference` is ALL-CAPS (no lowercase) while `typereference` may ALSO be ALL-CAPS (e.g., `INTEGER`, `PLMNidentity`, `E-RAB-ID`), **Phase 1 cannot always distinguish `ValueSetTypeAssignment` from `ObjectSetAssignment` or `ValueAssignment` from `ObjectAssignment` until Phase 2 resolves whether `Bar` is a `Type` or a `CLASS`!** Capture ambiguous `{ ... }` bodies as balanced token slices in Phase 1 and re-parse in Phase 2!
5. **`--` inline comment termination**: Never treat `--` as always-to-EOL; `-- foo -- INTEGER` has live token `INTEGER` on the same line (§12.6.3).
6. **Nested `/* /* ... */ */`**: Maintain a nesting counter in the lexer (§12.6.4).
7. **Trailing commas**: Strictly forbidden in ASN.1 (`SEQUENCE`, `ENUMERATED`, `CHOICE`, `IMPORTS`, `EXPORTS`).
