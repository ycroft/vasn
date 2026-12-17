# ITU-T X.682 — General, Table, Component Relation & Contents Constraints Quick-Reference

> **Authority**: Recommendation ITU-T X.682 (02/2021) | ISO/IEC 8824-3:2021 — Edition 6.0, approved 2021-02-13 (DOI `11.1002/1000/14470`, 20 pp.)
> **Local Source**: `.specs/syntax/T-REC-X.682-202102-I.pdf` (`.txt`)
> **Target Consumers**: `vasn-peg`, `vasn-compiler` (Phase 2 IOC & Table Constraint Lowering), `vasn-ir` (Open Type Dispatch Tables), `vasn-codec-aper`/`uper`
> **Scope Focus**: `UserDefinedConstraint`, `SimpleTableConstraint`, **`ComponentRelationConstraint` (`@` vs `@.` scoping)**, `ContentsConstraint` (`CONTAINING`), and end-to-end 3GPP S1AP / LTE RRC / NR RRC Open Type binding.

---

## 1. General Constraint Overview (§6–§8)

`GeneralConstraint` plugs into X.680 §49.6 `Constraint ::= "(" ConstraintSpec ExceptionSpec ")"` as an alternative to `SubtypeConstraint` (§6.1):

```ebnf
GeneralConstraint ::=
    UserDefinedConstraint    -- §9
  | TableConstraint          -- §10
  | ContentsConstraint       -- §11
```
- **Additional reserved words (§7.1)**: `CONSTRAINED`, `CONTAINING`, `ENCODED`, `BY`.
- **Extensibility interaction (X.680 §50.11 Note)**: Unlike `SubtypeConstraint`, applying a `GeneralConstraint` to an extensible parent type does **NOT** strip the parent type's extensibility.
- **No PER-visibility of `UserDefinedConstraint` or `TableConstraint` on value range**: Under X.691 PER, table constraints do **not** narrow the bit-width of fixed-type `ObjectClassFieldType` fields (e.g., `S1AP-PROTOCOL-IES.&id ({IEsSetParam})` is still encoded using `ProtocolIE-ID`'s own `INTEGER (0..65535)` range!), **EXCEPT** that `ComponentRelationConstraint` binds the runtime concrete type of **Open Type** fields for structured decoding/encoding!

---

## 2. User-Defined Constraints (`CONSTRAINED BY`) (§9)

```ebnf
UserDefinedConstraint ::=
    CONSTRAINED BY "{" UserDefinedConstraintParameter "," * "}"

UserDefinedConstraintParameter ::=
    Governor ":" Value           -- Governor shall be a Type
  | Governor ":" Object          -- Governor shall be a DefinedObjectClass
  | DefinedObjectSet
  | Type
  | DefinedObjectClass
```
- Human-readable constraint typically documented via comments inside `{ ... }` (§9.2); not fully machine-processable (§9 Note 1).
- Parameters may be inline definitions or dummy references from an X.683 `ParameterizedAssignment` (§9.3).
- `ExceptionSpec` (`! ...`) is permitted on `UserDefinedConstraint` (X.680 §49.6).
- **`vasn-compiler` handling**: Parse cleanly in `vasn-peg`, preserve AST node for diagnostics/tooling, emit **zero** PER wire-encoding constraint effect.

---

## 3. Table Constraints & Component Relation Constraints (§10)

### 3.1 Applicability & Grammar (§10.1–§10.3, §10.7)
- A `TableConstraint` can **ONLY** be applied to an `ObjectClassFieldType` (X.681 §14.1) or an `InstanceOfType` (X.681 Annex C; constrained per X.682 Annex A) (§10.1).

```ebnf
TableConstraint ::= SimpleTableConstraint | ComponentRelationConstraint

SimpleTableConstraint ::= ObjectSet                          -- i.e., "{" ObjectSetSpec "}"

ComponentRelationConstraint ::=
    "{" DefinedObjectSet "}" "{" AtNotation "," + "}"

AtNotation ::=
    "@" ComponentIdList               -- Alternative 1: OUTERMOST enclosing SET/SEQUENCE/CHOICE
  | "@" "." Level ComponentIdList     -- Alternative 2: INNERMOST SET/SEQUENCE + walk UP
Level ::= "." Level | empty
ComponentIdList ::= identifier "." +
```

> **PEG Syntax Distinction**:
> - `SimpleTableConstraint`: `({ErrorSet})` or `({ obj1 | obj2 })` — single brace pair (`ObjectSet`), optionally followed by `ExceptionSpec`.
> - `ComponentRelationConstraint`: `({ErrorSet}{@errorCategory, @.errorCode})` — **two** adjacent brace groups: `{ DefinedObjectSet }` followed immediately by `{ AtNotation,+ }`!
> - **Disambiguation rule (X.681 §14.3)**: On a fixed-type `ObjectClassFieldType`, if `({Name})` could match either `SimpleTableConstraint` or `SingleValue`, it **MUST** be interpreted as `SimpleTableConstraint`!

### 3.2 `SimpleTableConstraint` Semantics (§10.4–§10.6)
- The constraining `ObjectSet` is governed by the class in `ObjectClassFieldType` (§10.4).
- Using the class's `FieldName` column in the **associated table** (X.681 §13) of `ObjectSet` (§10.6):
  - **(a) Type field**: component may be any value of any type appearing in any row of that column.
  - **(b) Value field**: component may be any value appearing in any row of that column.
  - **(c) Value set field**: component may be any value belonging to any value set in any row of that column.
  - **Empty result (§10.6 Note)**: If no permissible value exists (all cells empty), the constraint is always violated whenever the component is present.

### 3.3 `ComponentRelationConstraint` — `@` vs `@.` Scoping Rules (§10.8–§10.10)

**THIS IS ONE OF THE MOST FREQUENT COMPILER BUG SOURCES IN ASN.1!**

Each `identifier` in `ComponentIdList` (`id1.id2...idN`) navigates downward through `SET`, `SEQUENCE`, or `CHOICE` components; only the final `idN` may be a non-container type (§10.8–§10.9).

The **starting parent structure** for the first `identifier` in `ComponentIdList` is determined by **§10.10**:

| Syntax | `Level` dots | Starting Parent Structure (§10.10) |
| :--- | :--- | :--- |
| **`@id`** (NO dot after `@`) | N/A (Alt 1) | The **OUTERMOST** textually enclosing `SET`, `SEQUENCE`, or `CHOICE` type in the enclosing type assignment! |
| **`@.id`** (1 dot total) | 0 extra dots | The **INNERMOST** textually enclosing `SET` or `SEQUENCE` type! (Direct sibling of the referencing component.) |
| **`@..id`** (2 dots total) | 1 extra dot | Move **UP 1** enclosing construction (`SET`, `SET OF`, `SEQUENCE`, `SEQUENCE OF`, `CHOICE`) from the innermost `SET`/`SEQUENCE`. |
| **`@...id`** (3 dots total) | 2 extra dots | Move **UP 2** enclosing constructions from the innermost `SET`/`SEQUENCE`. |
| **`@.` + `k` extra dots + `id`** | `k` extra dots | Move **UP `k`** enclosing constructions (`SET`, `SET OF`, `SEQUENCE`, `SEQUENCE OF`, `CHOICE`) from the innermost `SET`/`SEQUENCE`. (`k` shall not exceed the number of enclosing constructions.) |

> **CRITICAL COUNTING TRAP (`SEQUENCE OF` / `SET OF` COUNTS AS A LEVEL!)**:
> Look at the normative example directly from **X.682 §10.10**:
> ```asn1
> ErrorMessage ::= SEQUENCE {                          -- Level 4 (OUTERMOST)
>     severity   ERROR.&severity({Errors}),
>     parameters SEQUENCE OF                           -- Level 3 (counts as 1 level!)
>                SEQUENCE {                            -- Level 2 (contains errorId)
>                    errorId ERROR.&id({Errors}),
>                    data    SEQUENCE OF               -- Level 1 (counts as 1 level!)
>                            SEQUENCE {                -- Level 0 (INNERMOST enclosing SEQUENCE)
>                                value ERROR.&Type({Errors}{@severity, @...errorId}),
>                                text  VisibleString
>                            }
>                }
> }
> ```
> - `@severity` -> no dot after `@` -> starts at **Level 4** (`ErrorMessage`, outermost `SEQUENCE`) -> finds `severity`!
> - `@...errorId` -> `@.` (starts at Level 0, innermost `SEQUENCE`) + **2 additional dots** (`..`) -> walks UP 2 constructions:
>   - Step 1 up: `Level 0` -> `Level 1` (`SEQUENCE OF`)
>   - Step 2 up: `Level 1` -> `Level 2` (`SEQUENCE { errorId, data }`) -> finds `errorId`!
> - In a flat `SEQUENCE { id ..., value ... }`, **`@id` and `@.id` resolve to the EXACT same field** (`id`), which is why 3GPP S1AP writes `@id` in `ProtocolIE-Field` and `@procedureCode` in `InitiatingMessage`!
> - **However**, if `ProtocolIE-Field` is ever nested inside another inline `SEQUENCE` in the same assignment, `@id` would point to the **outermost** `SEQUENCE` whereas `@.id` points to the **innermost** `SEQUENCE`! Note also: a `typereference` boundary stops textual enclosure — "outermost textually enclosing" means outermost within the current type definition (e.g., `TypeAssignment` RHS), NOT across separate named `TypeAssignment`s!

### 3.4 Semantic & Row-Selection Rules (§10.11–§10.21)
- **Terminology (§3.4, §10.11–§10.13)**:
  - **Referencing component**: the component carrying `({Set}{@...})` (e.g., `value`).
  - **Referenced component(s)**: component(s) pointed to by `AtNotation` (e.g., `id`, `procedureCode`).
  - **Constrained type (§10.13)**: the innermost `Type` that textually contains BOTH the referencing component AND all referenced components.
- **Structural validity rules**:
  - **Same CHOICE branch (§10.14)**: If referencing component is inside a `CHOICE` at any depth, no referenced component may live in a **different** alternative of that same `CHOICE`.
  - **Same class & constraining set (§10.15)**: Referencing and all referenced components MUST be `ObjectClassFieldType`s of the **same `CLASS`**, and every referenced component MUST be a value field or value-set field constrained by the **same `ObjectSet`** as the referencing component.
- **Evaluation & Row Selection (§10.17–§10.21)**:
  1. If referencing component is **absent** -> constraint is **satisfied** (§10.17).
  2. If referencing component is **present** and ANY referenced component is **absent** -> constraint is **VIOLATED** (§10.18).
  3. If both are **present** -> compute **selected rows** in the constraining table matching all referenced components' runtime values (§10.19):
     - Value field: column cell value `==` runtime value;
     - Value-set field: runtime value `∈` column cell value set.
  4. Apply `SimpleTableConstraint` using ONLY the selected rows to the referencing component (§10.20).
  5. **Uniqueness guarantee (§10.21)**: When the referencing component is a **type field**, **variable-type value field**, or **variable-type value-set field** (i.e., an **Open Type**), and at least one referenced component is a **`UNIQUE` identifier field** (X.681 §9.6), then at runtime there MUST be **EXACTLY ONE** selected row (otherwise at least one).
  6. **Extensible Object Set exception (X.681 Annex E.2)**: If the constraining object set is **extensible** (`...`), and the runtime `UNIQUE` identifier value matches **zero** rows in the known table, it is **NOT a decode error**! The decoder frames the open type via its PER length determinant and preserves/skips the unknown payload. If the `UNIQUE` value **DOES** match a row, the open type MUST decode as that row's concrete type!

---

## 4. Contents Constraints (`CONTAINING` / `ENCODED BY`) (§11)

### 4.1 Grammar & Restrictions (§11.1–§11.3)
```ebnf
ContentsConstraint ::=
    CONTAINING Type
  | ENCODED BY Value                      -- Value must be OBJECT IDENTIFIER (§11.2)
  | CONTAINING Type ENCODED BY Value
```
- **Applicability (§11.3)**: ONLY allowed on `OCTET STRING` and on `BIT STRING` defined **without** a `NamedBitList`.
- **No chained constraints (§11.3 & Note)**: A type with a `ContentsConstraint` shall NOT have further constraints applied to it, either before or after, directly or via `typereference`!
  - Illegal (§11.3 Note): `BIT STRING (CONTAINING BOOLEAN) (SIZE (2))` and `BIT STRING (SIZE (2)) (CONTAINING BOOLEAN)`.
  - *(Note: §11.4(b) & §11.6(b) describe length-constraint interaction in legacy/combined forms, e.g., `(SIZE(1..16) ^ (CONTAINING ...))` is also forbidden because `GeneralConstraint` is not a `SubtypeElement`; in practice 3GPP specs write `OCTET STRING (CONTAINING SomeRrcPdu)` with no `SIZE` constraint, or occasionally legacy `OCTET STRING (SIZE(...)) (CONTAINING ...)` — `vasn-compiler` should warn or allow an opt-in compat mode if any real 3GPP file violates §11.3!)*

### 4.2 Semantics & 3GPP RRC Usage (§11.4–§11.6)
- **`CONTAINING Type` (§11.4)**: The `OCTET STRING` / `BIT STRING` carries the encoding of `Type` produced using the **same encoding rules** as the outer message (e.g., UPER in LTE/NR RRC, APER in S1AP).
  - For `OCTET STRING (CONTAINING Type)`: the encoding of `Type` MUST be a multiple of 8 bits (satisfied by PER octet-padding the complete encoding of `Type`, §11.4(a)).
  - **3GPP LTE/NR RRC heavily uses this!** E.g., `OCTET STRING (CONTAINING HandoverPreparationInformation)`, `OCTET STRING (CONTAINING UE-NR-Capability)`, `OCTET STRING (CONTAINING SystemInformationBlockType1)` — in `vasn-codec-*` this is encoded as an outer `OCTET STRING` length + bytes, while `vasn-tracer` / optional deep-decode mode can recursively decode the inner `Type` using the same PER variant and attach nested `BitSpan`s!
- **`ENCODED BY oid` (§11.5)**: Opaque octets/bits encoded by external rule `oid`.
- **`CONTAINING Type ENCODED BY oid` (§11.6)**: Inner `Type` encoded using the encoding rules identified by `oid`.

---

## 5. `InstanceOfType` Table Constraints (Annex A)

Only `SimpleTableConstraint` may be applied to `INSTANCE OF Class ({ObjSet})` (Annex A.2). Its equivalent `SEQUENCE` is:
```asn1
[UNIVERSAL 8] IMPLICIT SEQUENCE {
    type-id <Class>.&id   ({ <ObjSet> }),
    value   [0] <Class>.&Type ({ <ObjSet> }{@.type-id})
}
```

---

## 6. End-to-End 3GPP S1AP Open Type Binding Walkthrough

In 3GPP TS 36.413 (S1AP), **every PDU** and **every Information Element** relies on X.681 + X.682 + X.683 working together:

### 6.1 Top-Level PDU (`InitiatingMessage`)
```asn1
InitiatingMessage ::= SEQUENCE {
    procedureCode  S1AP-ELEMENTARY-PROCEDURE.&procedureCode     ({S1AP-ELEMENTARY-PROCEDURES}),
    criticality    S1AP-ELEMENTARY-PROCEDURE.&criticality       ({S1AP-ELEMENTARY-PROCEDURES}{@procedureCode}),
    value          S1AP-ELEMENTARY-PROCEDURE.&InitiatingMessage ({S1AP-ELEMENTARY-PROCEDURES}{@procedureCode})
}
```
1. `procedureCode`: Fixed-type `ObjectClassFieldType` -> resolves to `ProcedureCode` (`INTEGER (0..255)`). In APER: **1 aligned octet** (`8 bits`).
2. `criticality`: Fixed-type `ObjectClassFieldType` -> resolves to `Criticality` (`ENUMERATED { reject, ignore, notify }`). Component relation `{@procedureCode}` validates consistency against table row, does **not** alter PER encoding (`2 bits`).
3. `value`: Type-field `ObjectClassFieldType` -> **OPEN TYPE** (X.681 §14.2)!
   - In APER/UPER (X.691): encoded as **Open Type Field** = PER length determinant (in octets, aligned in APER) + complete PER encoding of the concrete type selected by `S1AP-ELEMENTARY-PROCEDURES[procedureCode].&InitiatingMessage` (e.g., `procedureCode == 17` -> `S1SetupRequest`).

### 6.2 IE Container Element (`ProtocolIE-Field`)
```asn1
ProtocolIE-Field { S1AP-PROTOCOL-IES : IEsSetParam } ::= SEQUENCE {
    id           S1AP-PROTOCOL-IES.&id          ({IEsSetParam}),
    criticality  S1AP-PROTOCOL-IES.&criticality ({IEsSetParam}{@id}),
    value        S1AP-PROTOCOL-IES.&Value       ({IEsSetParam}{@id})
}
```
After X.683 monomorphization with `IEsSetParam = S1SetupRequestIEs`:
- `id`: `ProtocolIE-ID` (`INTEGER (0..65535)` -> 16-bit APER integer).
- `criticality`: `Criticality` (2-bit ENUMERATED).
- `value`: **OPEN TYPE** dispatched by `id` through the flattened static dispatch table for `S1SetupRequestIEs`:

```text
vasn-ir OpenTypeDispatchTable (S1SetupRequestIEs, extensible = true):
  key_member_idx = 0 (field `id`), key_width = u16
  entries (sorted by id for binary search / SIMD parallel u16 compare):
    id = 59  (id-Global-ENB-ID)    -> TypeId(Global-ENB-ID)
    id = 60  (id-eNBname)          -> TypeId(ENBname)
    id = 64  (id-SupportedTAs)     -> TypeId(SupportedTAs)
    id = 137 (id-DefaultPagingDRX) -> TypeId(PagingDRX)
    ...
  on_miss: extensible == true -> read APER open-type length determinant & skip/capture raw bytes!
```

### 6.3 Compiler Lowering Checklist (`vasn-compiler` Phase 2)
1. **Resolve `@` / `@.` paths** on the AST **after** X.683 monomorphization and `COMPONENTS OF` expansion, tracking the lexical stack of enclosing `(SET | SET OF | SEQUENCE | SEQUENCE OF | CHOICE)` nodes.
2. **Validate X.682 §10.14–§10.15**: same class, same object set, referenced component is a fixed-type value/value-set field, not in a sibling `CHOICE` arm.
3. **Require `UNIQUE` key for 1-to-1 dispatch (§10.21)**: verify the referenced field has `UNIQUE` on the class; verify no duplicate `UNIQUE` key values exist within the flattened `ObjectSet` (X.681 §9.7).
4. **Emit flat `vasn-ir` dispatch table**: map `key_value -> target_type_id` sorted by `key_value` (enables O(1) jump table / SIMD `u16` match in Tier 2 and binary search in Tier 0), recording `is_extensible: bool` from the `ObjectSet` (X.681 §12.3, §12.9, Annex E.2).
5. **Ordering hazard check**: In ASN.1 a referenced component (`@id`) MAY textually appear *after* the referencing component in unusual specs; in 3GPP S1AP/NGAP/F1AP/E1AP the key (`id`/`procedureCode`) always precedes `value`, enabling single-pass streaming decode. Flag any backward-referenced open type for two-pass buffered decode.
