# ITU-T X.681 — Information Object Specification (`CLASS` & `WITH SYNTAX`) Quick-Reference

> **Authority**: Recommendation ITU-T X.681 (02/2021) | ISO/IEC 8824-2:2021 — Edition 6.0, approved 2021-02-13 (DOI `11.1002/1000/14469`, 42 pp.)
> **Local Source**: `.specs/syntax/T-REC-X.681-202102-I.pdf` (`.txt`)
> **Target Consumers**: `vasn-peg`, `vasn-compiler` (Phase 1 balanced-token capture + Phase 2 dynamic `WITH SYNTAX` compiler & IOC lowering)
> **Scope Focus**: Full `CLASS` field specifications, `WITH SYNTAX` grammar rules, Information Objects & Object Sets, Associated Tables, `ObjectClassFieldType` (Open Type vs Fixed Type), and 3GPP S1AP (`TS 36.413`) patterns.

---

## 1. X.681 Lexical Items & Naming Rules (§7)

All X.681 lexical items extend X.680 §12 with the ampersand `&` character:

| Lexical Item | Clause | Rule | Case Convention (CRITICAL for Disambiguation!) |
| :--- | :--- | :--- | :--- |
| `objectclassreference` | §7.1 | Like `typereference`, **NO lower-case letters** (`A–Z`, `0–9`, `-`) | ALL-CAPS (e.g., `S1AP-PROTOCOL-IES`) |
| `objectreference` | §7.2 | Like `valuereference` (starts `a–z`) | lower-start (e.g., `s1Setup`) |
| `objectsetreference` | §7.3 | Like `typereference` (starts `A–Z`) | Upper-start (e.g., `S1SetupRequestIEs`) |
| `typefieldreference` | §7.4 | `&` + `typereference` (starts `&A–Z`) | Upper-start (`&Value`, `&InitiatingMessage`) |
| `valuefieldreference` | §7.5 | `&` + `valuereference` (starts `&a–z`) | lower-start (`&id`, `&criticality`, `&presence`) |
| `valuesetfieldreference` | §7.6 | `&` + `typereference` (starts `&A–Z`) | Upper-start (`&AllowedCodes`) |
| `objectfieldreference` | §7.7 | `&` + `objectreference` (starts `&a–z`) | lower-start (`&linkedOp`) |
| `objectsetfieldreference` | §7.8 | `&` + `objectsetreference` (starts `&A–Z`) | Upper-start (`&Errors`) |
| `word` | §7.9 | Like `typereference`, **NO lower-case letters AND NO digits** (`A–Z`, `-` only; no trailing `-`, no `--`) | ALL-CAPS alpha+hyphen ONLY (e.g., `INITIATING`, `CRITICALITY`, `ID`) |

- **Additional reserved words (§7.10)**: `CLASS`, `INSTANCE`, `SYNTAX`, `UNIQUE` (plus built-in useful classes `TYPE-IDENTIFIER`, `ABSTRACT-SYNTAX` §8.4).
- **Nominal Class Identity (§8.2)**: Information objects and object sets MUST be governed by the **same** `objectclassreference` (or a simple alias `C2 ::= C1`). Two textually identical inline `CLASS { ... }` definitions are **distinct classes** and incompatible!

---

## 2. Information Object Class Definition (`CLASS { ... }`) (§9)

### 2.1 Grammar (§9.1–§9.4)
```ebnf
ObjectClassAssignment ::= objectclassreference "::=" ObjectClass
ObjectClass           ::= DefinedObjectClass | ObjectClassDefn | ParameterizedObjectClass
ObjectClassDefn       ::= CLASS "{" FieldSpec "," + "}" WithSyntaxSpec?
WithSyntaxSpec        ::= WITH SYNTAX SyntaxList

FieldSpec ::= TypeFieldSpec
            | FixedTypeValueFieldSpec
            | VariableTypeValueFieldSpec
            | FixedTypeValueSetFieldSpec
            | VariableTypeValueSetFieldSpec
            | ObjectFieldSpec
            | ObjectSetFieldSpec

PrimitiveFieldName ::= typefieldreference | valuefieldreference | valuesetfieldreference
                     | objectfieldreference | objectsetfieldreference
FieldName          ::= PrimitiveFieldName "." +    -- link chain, e.g., &Errors.&errorCode
```
- All `PrimitiveFieldName`s within a single `CLASS` definition MUST be distinct (§9.13).

### 2.2 The 7 Field Specification Kinds (§9.5–§9.12)

| # | Kind | Clause | Exact Grammar | Key Rules & Disambiguation |
| :--- | :--- | :--- | :--- | :--- |
| 1 | **Type field** | §9.5 | `&TypeField (OPTIONAL \| DEFAULT Type)?` | Starts `&Upper`; NO governing type/class follows (only `,`, `}`, `OPTIONAL`, or `DEFAULT`). Holds an arbitrary ASN.1 `Type`. |
| 2 | **Fixed-type value field** | §9.6–9.7 | `&valField Type UNIQUE? (OPTIONAL \| DEFAULT Value)?` | Starts `&lower`; followed by `Type`. **`UNIQUE`** marks it as an **identifier field** (§3.4.8): unambiguous across any ObjectSet (§9.7), and **`UNIQUE` CANNOT combine with `DEFAULT Value`** (§9.6; `UNIQUE OPTIONAL` is allowed). |
| 3 | **Variable-type value field** | §9.8 | `&valField FieldName (OPTIONAL \| DEFAULT Value)?` | Starts `&lower`; followed by `FieldName` (`&TypeField` or `&obj.&TypeField` chain of object fields). **Coupling**: (a) if referenced type field is `OPTIONAL`, this MUST be `OPTIONAL`; (b) if `DEFAULT Value`, referenced type field MUST have `DEFAULT Type` and `Value` must belong to it. |
| 4 | **Fixed-type value set field** | §9.9 | `&ValSetField Type (OPTIONAL \| DEFAULT ValueSet)?` | Starts `&Upper`; followed by `Type`. Holds a non-empty value set (subtype of `Type`). |
| 5 | **Variable-type value set field** | §9.10 | `&ValSetField FieldName (OPTIONAL \| DEFAULT ValueSet)?` | Starts `&Upper`; followed by `FieldName` (type field). Same `OPTIONAL`/`DEFAULT` coupling rules (a) and (b) as #3. |
| 6 | **Object field** (link field) | §9.11 | `&objField DefinedObjectClass (OPTIONAL \| DEFAULT Object)?` | Starts `&lower`; followed by `DefinedObjectClass` (ALL-CAPS). May recursively reference the class being defined. |
| 7 | **Object set field** (link field) | §9.12 | `&ObjSetField DefinedObjectClass (OPTIONAL \| DEFAULT ObjectSet)?` | Starts `&Upper`; followed by `DefinedObjectClass` (ALL-CAPS). |

> **Phase 1 vs Phase 2 FieldSpec Disambiguation Trap**:
> Because an ALL-CAPS token like `ERROR` or `PLMN` could syntactically be EITHER a `Type` (`typereference`) OR a `DefinedObjectClass` (`objectclassreference`), Phase 1 cannot distinguish:
> - `#2 FixedTypeValueFieldSpec` (`&f MY-TYPE`) vs `#6 ObjectFieldSpec` (`&f MY-CLASS`)
> - `#4 FixedTypeValueSetFieldSpec` (`&F MY-TYPE`) vs `#7 ObjectSetFieldSpec` (`&F MY-CLASS`)
> **Solution**: In Phase 1, parse `&name GovernorSpec ...` generically when the governor is a bare ALL-CAPS reference; resolve to Value/ValueSet vs Object/ObjectSet in Phase 2 once the symbol table knows whether the identifier is a `Type` or a `CLASS`!

### 2.3 Recursive Class Termination Rule (§9.15)
Recursive `CLASS` definitions via link fields (`&obj` / `&ObjSet`) ARE permitted (e.g., `OPERATION.&Linked OPERATION OPTIONAL`), **provided** at least one link field in every cycle has an `OPTIONAL` or `DEFAULT` spec (§9.15).

---

## 3. `WITH SYNTAX` Specification Rules (§10)

### 3.1 Grammar (§10.5, §10.7)
```ebnf
WithSyntaxSpec   ::= WITH SYNTAX SyntaxList
SyntaxList       ::= "{" TokenOrGroupSpec empty + "}"
TokenOrGroupSpec ::= RequiredToken | OptionalGroup
OptionalGroup    ::= "[" TokenOrGroupSpec empty + "]"
RequiredToken    ::= Literal | PrimitiveFieldName
Literal          ::= word | ","
```
> **CRITICAL LEXER/PARSER TRAP (§10.5 Note 2)**:
> Inside `SyntaxList`, `[[` and `]]` are **NOT** X.680 version brackets — they MUST be split into two `[` tokens or two `]` tokens (e.g., `[INITIATING MESSAGE &InitiatingMessage [SUCCESSFUL OUTCOME &SuccessfulOutcome]]`)!

### 3.2 Forbidden `word` Literals (§10.6)
A `word` used as a `Literal` in `WITH SYNTAX` MUST NOT be any of these **32** reserved words (all keywords that can begin a `Type`, `Value`, `ValueSet`, `Object`, `ObjectSet`, plus `END`):
```text
ABSTRACT-SYNTAX   BIT             BOOLEAN         CHARACTER
CHOICE            CONTAINING      DATE            DATE-TIME
DURATION          EMBEDDED        END             ENUMERATED
EXTERNAL          FALSE           INSTANCE        INTEGER
MINUS-INFINITY    NOT-A-NUMBER    NULL            OBJECT
OCTET             OID-IRI         PLUS-INFINITY   REAL
RELATIVE-OID      RELATIVE-OID-IRI SEQUENCE       SET
TIME              TIME-OF-DAY     TRUE            TYPE-IDENTIFIER
```
- **Allowed reserved words (§10.6 Note)**: All other ASN.1 reserved words (e.g., `WITH`, `BY`, `OPTIONAL`, `DEFAULT`, `UNIQUE`, `CLASS`, `PRESENT`, `ABSENT`, `FROM`, `SIZE`, `ALL`, `EXCEPT`, `OF`) **ARE** allowed as `Literal` words!
- **Precedence (§10.6 Note)**: When parsing a `DefinedSyntax` object, if a `word` matches both a `Literal` in the class's `SyntaxList` and a module `typereference`/`objectsetreference`, **the `Literal` takes precedence**!

### 3.3 Well-Formedness & LL(1) Parsing Semantics (§10.4, §10.8–§10.12)
1. **Phase 1 Balanced-Brace Guarantee (§10.4 Note)**: Any `DefinedSyntax` instance can be lexically delimited **without knowing the class's `WITH SYNTAX`** by:
   - Skipping ASN.1 comments (`--`, `/* */`);
   - Treating `cstring` literals as atomic tokens;
   - Matching `{` ... `}` nesting depth until the closing `}`!
   - **This is the exact normative foundation for `vasn-compiler`'s 2-phase architecture!**
2. **Exact-once coverage (§10.9)**: Every `PrimitiveFieldName` defined in `CLASS { ... }` MUST appear **precisely once** in `SyntaxList`.
3. **Mandatory fields (§10.11)**: Every instance of `DefinedSyntax` MUST populate all mandatory fields (those without `OPTIONAL` or `DEFAULT`).
4. **Greedy 1-token `OptionalGroup` decision (§10.10)**: When an `OptionalGroup` `[ ... ]` is reached during parsing, if the next lexical token is syntactically acceptable as the **first lexical item** of that group, the group is assumed **present** (commit to it); otherwise it is assumed **absent**.
5. **Anti-ambiguity restrictions (§10.12)**:
   - **(a)** Every `OptionalGroup` must contain at least one `PrimitiveFieldName` or nested `OptionalGroup`.
   - **(b)** At no point may a `Setting` be ambiguous between two different `FieldName`s.
   - **(c)** If an `OptionalGroup` starts with a `Literal`, the first token following that `OptionalGroup` must also be a `Literal` distinct from the first `Literal` of all immediately preceding `OptionalGroup`s (ensures LL(1) dispatch!).
   - **(d)** User rule: if a `Literal` inside an `OptionalGroup` is written, at least one `Setting` for a `PrimitiveFieldName` inside that `OptionalGroup` MUST also be present (e.g., `[LITERAL [A &f1] [B &f2]]` forbids bare `LITERAL`).

### 3.4 Worked 3GPP S1AP `WITH SYNTAX` Examples (TS 36.413)
#### Example A: `S1AP-PROTOCOL-IES`
```asn1
S1AP-PROTOCOL-IES ::= CLASS {
    &id           ProtocolIE-ID UNIQUE,
    &criticality  Criticality,
    &Value,
    &presence     Presence
}
WITH SYNTAX {
    ID            &id
    CRITICALITY   &criticality
    TYPE          &Value
    PRESENCE      &presence
}
```
- **Phase 1**: Parses `S1AP-PROTOCOL-IES` class definition and its `SyntaxList`: `[Lit("ID"), Field(&id), Lit("CRITICALITY"), Field(&criticality), Lit("TYPE"), Field(&Value), Lit("PRESENCE"), Field(&presence)]`. When parsing an object set like `S1SetupRequestIEs S1AP-PROTOCOL-IES ::= { { ID id-Global-ENB-ID CRITICALITY reject TYPE Global-ENB-ID PRESENCE mandatory } | ... , ... }`, Phase 1 captures each `{ ... }` element as `RawSyntaxTokens`.
- **Phase 2**: Compiles `SyntaxList` into a linear `vasn-peg` matcher:
  1. Match `word("ID")` -> parse `Setting::Value` governed by `ProtocolIE-ID` -> binds `&id = id-Global-ENB-ID`
  2. Match `word("CRITICALITY")` -> parse `Setting::Value` governed by `Criticality` -> binds `&criticality = reject`
  3. Match `word("TYPE")` -> parse `Setting::Type` -> binds `&Value = Global-ENB-ID`
  4. Match `word("PRESENCE")` -> parse `Setting::Value` governed by `Presence` -> binds `&presence = mandatory`

#### Example B: `S1AP-ELEMENTARY-PROCEDURE` (with OptionalGroups & multi-word literals!)
```asn1
S1AP-ELEMENTARY-PROCEDURE ::= CLASS {
    &InitiatingMessage,
    &SuccessfulOutcome    OPTIONAL,
    &UnsuccessfulOutcome  OPTIONAL,
    &procedureCode        ProcedureCode UNIQUE,
    &criticality          Criticality DEFAULT ignore
}
WITH SYNTAX {
    INITIATING MESSAGE    &InitiatingMessage
    [SUCCESSFUL OUTCOME   &SuccessfulOutcome]
    [UNSUCCESSFUL OUTCOME &UnsuccessfulOutcome]
    PROCEDURE CODE        &procedureCode
    [CRITICALITY          &criticality]
}
```
- Notice consecutive `word` literals (`INITIATING` `MESSAGE`, `SUCCESSFUL` `OUTCOME`, `UNSUCCESSFUL` `OUTCOME`, `PROCEDURE` `CODE`) — whitespace-separated, NO commas!
- Notice §10.12(c) satisfied: optional groups start with `SUCCESSFUL`, `UNSUCCESSFUL`, followed by mandatory `PROCEDURE` (all distinct leading literals), then optional `CRITICALITY` followed by `}`!
- When `CRITICALITY` is omitted (e.g., `handoverNotification`), `&criticality` gets `DEFAULT ignore`.

---

## 4. Information Objects (§11) & Information Object Sets (§12)

### 4.1 Information Object Definition (§11.1–§11.9)
```ebnf
ObjectAssignment ::= objectreference DefinedObjectClass "::=" Object
Object           ::= DefinedObject | ObjectDefn | ObjectFromObject | ParameterizedObject
ObjectDefn       ::= DefaultSyntax | DefinedSyntax
DefaultSyntax    ::= "{" FieldSetting "," * "}"
FieldSetting     ::= PrimitiveFieldName Setting
DefinedSyntax    ::= "{" DefinedSyntaxToken empty * "}"
DefinedSyntaxToken ::= Literal | Setting
Setting          ::= Type | Value | ValueSet | Object | ObjectSet
```
- **Mutual exclusion (§11.4)**: MUST use `DefaultSyntax` iff class has NO `WithSyntaxSpec`; MUST use `DefinedSyntax` iff class HAS `WithSyntaxSpec`.
- **`DefaultSyntax` (§11.5)**: Comma-separated, any field order, exact-once for mandatory fields, at-most-once for optional/default fields.
- **No recursion (§11.2)**: Recursive definition or recursive instantiation of an `objectreference` is **FORBIDDEN**.
- **Variable-type setting (§11.8–11.9)**: The setting of a variable-type value or value-set field uses the value notation of the type given in that object's type field — **NOT** open-type `Type : Value` notation!

### 4.2 Information Object Sets (§12 & Annex E)
```ebnf
ObjectSetAssignment ::= objectsetreference DefinedObjectClass "::=" ObjectSet
ObjectSet           ::= "{" ObjectSetSpec "}"
ObjectSetSpec       ::= RootElementSetSpec
                      | RootElementSetSpec "," "..."
                      | "..."
                      | "..." "," AdditionalElementSetSpec
                      | RootElementSetSpec "," "..." "," AdditionalElementSetSpec
ObjectSetElements   ::= Object | DefinedObjectSet | ObjectSetFromObjects | ParameterizedObjectSet
```
- **No recursion (§12.2)**: Recursive definition or instantiation of an `objectsetreference` is **FORBIDDEN**.
- **Empty extensible set `{ ... }` (§12.3)**: Legal! Indicates an initially empty object set that can grow dynamically (very common in 3GPP S1AP `ProtocolExtensionContainer` extension sets like `S1SetupRequestExtensions S1AP-PROTOCOL-EXTENSION ::= { ... }`). Every non-`{...}` object set must contain at least 1 object.
- **Set arithmetic (§12.4, X.680 §50.9)**: Supports `|` (`UNION`), `^` (`INTERSECTION`), `EXCEPT` (but NOT `ALL EXCEPT`, X.680 §50.3). All objects (root + extensions) participate in set arithmetic; if ANY operand is extensible, the result is extensible (§12.5, X.680 §50.9).
- **Non-inheritance of extensibility (§12.6–§12.7)**:
  - `ValueSetFromObjects` derived from an extensible object set is **NOT** extensible (§12.6).
  - A type constrained by a table constraint referencing an extensible object set does **NOT** inherit the extension marker onto the type itself (§12.7).
- **Runtime / Conformance Semantics of Extensible Object Sets (§12.8–§12.9, Annex E.2)**:
  - **Inextensible set (§12.8)**: Implementation MUST support all objects and MUST NOT encode unknown objects.
  - **Extensible set (§12.9, Annex E.2)**: Receiving an unknown `UNIQUE` identifier value (not in the known object set) is **NOT an error** — the decoder must handle/skip the open-type wrapper (in `vasn-tracer`, preserve as `$rawHex` for lossless round-tripping!). However, if the `UNIQUE` value **IS** found in the set, the payload MUST conform to that object's type!

---

## 5. Associated Tables (§13), `ObjectClassFieldType` (§14) & `InformationFromObjects` (§15)

### 5.1 Associated Table Flattening (§13)
Every object or object set defines a conceptual table:
- **Columns (§13.2)**: One column per `PrimitiveFieldName` of the class, plus recursively prefixed columns `link.&col` for every link field (`&obj` / `&ObjSet`).
- **Rows (§13.4)**: One row per object; each link field expands its parent row into the Cartesian product of rows from the subordinate object/object set's associated table.

### 5.2 `ObjectClassFieldType` (`CLASS.&field`) — Open Type vs Fixed Type (§14)
```ebnf
ObjectClassFieldType ::= DefinedObjectClass "." FieldName
ObjectClassFieldValue ::= OpenTypeFieldVal | FixedTypeFieldVal
OpenTypeFieldVal      ::= Type ":" Value
FixedTypeFieldVal     ::= BuiltinValue | ReferencedValue
```
| Category of Final Field in `FieldName` | Clause | Resulting ASN.1 Type | Value Notation | PER Encoding Rule |
| :--- | :--- | :--- | :--- | :--- |
| **Fixed-type value field** (`&id`) | §14.3 | The **concrete `Type`** from the class spec (e.g., `ProtocolIE-ID`) | `FixedTypeFieldVal` (§14.7) | Encoded directly as that concrete `Type` (no open-type wrapper!) |
| **Fixed-type value set field** (`&VS`) | §14.3 | The **concrete `Type`** from the class spec | `FixedTypeFieldVal` (§14.7) | Encoded directly as that concrete `Type` |
| **Type field** (`&Value`) | §14.2 | **OPEN TYPE** | `Type ":" Value` (§14.8) | Self-delimiting **Open Type field** (X.691 outer length determinant + complete encoding!) |
| **Variable-type value / value set field** | §14.4 | **OPEN TYPE** | `Type ":" Value` (§14.8) | Self-delimiting **Open Type field** |
| **Object / ObjectSet field** | §14.5 | **ILLEGAL** | N/A | Compile error |

- **CRITICAL Open Type Rules (§14.2)**:
  1. **Cannot** be used directly/indirectly as the type of a value/value-set field in a `CLASS` (§14.2(a)).
  2. **Indeterminate tag (§14.2(b))**: Cannot appear where a distinct tag is required unless explicitly tagged; conflicts with conceptually-added extension elements (§14.2 Note 2).
  3. **NEVER `IMPLICIT`-tagged (§14.2(c))**: Always `EXPLICIT` under `AUTOMATIC TAGS` (X.680 §31.2.7(c)).
  4. **Self-delimiting wire requirement (§14.2(d))**: Encoding rules MUST allow a receiver to skip/frame the open type without knowing its concrete type (in X.691 APER/UPER, this mandates wrapping the encoded value in a length determinant + octet-aligned byte payload!).
- **Disambiguation Trap (§14.3)**: When a fixed-type `ObjectClassFieldType` is followed by `({Foo})`, if `Foo` could be parsed as either a `SimpleTableConstraint` (X.682 §10.3) or a `SingleValue` (X.680 §51.2), it **SHALL be interpreted as `SimpleTableConstraint`**!

### 5.3 `InformationFromObjects` Extraction Matrix (§15, Table 1)
Syntax: `ReferencedObjects "." FieldName` where `ReferencedObjects ::= DefinedObject | ParameterizedObject | DefinedObjectSet | ParameterizedObjectSet` (§15.1). Split into *first part* (all before last `.`) and *second part* (last `PrimitiveFieldName`, §15.4):

| First Part | Second Part (Final Field) | Resulting Construct | Semantics |
| :--- | :--- | :--- | :--- |
| **object** | fixed-type value field | `ValueFromObject` | Single `Value` |
| **object** | variable-type value field | `ValueFromObject` | Single `Value` |
| **object** | fixed-type value set field | `ValueSetFromObjects` | Equivalent to `CLASS.&f ({obj})` (§15.7) |
| **object** | variable-type value set field | **NOT PERMITTED** | Compile error |
| **object** | type field | `TypeFromObject` | The concrete `Type` in that object |
| **object** | object field | `ObjectFromObject` | Single `Object` |
| **object** | object set field | `ObjectSetFromObjects` | `ObjectSet` |
| **object set** | fixed-type value field | `ValueSetFromObjects` | Equivalent to `CLASS.&f ({ObjSet})` (§15.8) |
| **object set** | fixed-type value set field | `ValueSetFromObjects` | Equivalent to `CLASS.&f ({ObjSet})` (§15.8) |
| **object set** | variable-type value / value set / type field | **NOT PERMITTED** | Compile error (§15.11) |
| **object set** | object field | `ObjectSetFromObjects` | Set of objects in that column |
| **object set** | object set field | `ObjectSetFromObjects` | Union of all object sets in that column (§15.10) |

- **Empty column rule (§15.12–15.13)**: Extracting an all-empty column via `ObjectSetFromObjects` yields an empty inextensible object set (valid in set arithmetic, illegal directly in a table constraint). All other extractions from an all-empty column are illegal unless directly setting an `OPTIONAL`/`DEFAULT` field of another object.

---

## 6. Useful Built-In Classes & `INSTANCE OF` (Annex A–C)

- **`TYPE-IDENTIFIER` (Annex A, auto-imported)**:
  ```asn1
  TYPE-IDENTIFIER ::= CLASS { &id OBJECT IDENTIFIER UNIQUE, &Type }
  WITH SYNTAX { &Type IDENTIFIED BY &id }
  ```
- **`ABSTRACT-SYNTAX` (Annex B, auto-imported)**:
  ```asn1
  ABSTRACT-SYNTAX ::= CLASS {
      &id       OBJECT IDENTIFIER UNIQUE,
      &Type,
      &property BIT STRING { handles-invalid-encodings(0) } DEFAULT {}
  }
  WITH SYNTAX { &Type IDENTIFIED BY &id [HAS PROPERTY &property] }
  ```
- **`INSTANCE OF DefinedObjectClass` (Annex C)**:
  - Tag `UNIVERSAL 8` (C.4). `DefinedObjectClass` must be derived from `TYPE-IDENTIFIER` (C.1).
  - Associated sequence type (under `EXPLICIT TAGS`, C.6–C.7):
    ```asn1
    SEQUENCE { type-id <Class>.&id, value [0] <Class>.&Type }
    ```
