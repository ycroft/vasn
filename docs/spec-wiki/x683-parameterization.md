# ITU-T X.683 — Parameterization of ASN.1 Specifications Quick-Reference

> **Authority**: Recommendation ITU-T X.683 (02/2021) | ISO/IEC 8824-4:2021 — Edition 6.0, approved 2021-02-13 (DOI `11.1002/1000/14471`, 22 pp.)
> **Local Source**: `.specs/syntax/T-REC-X.683-202102-I.pdf` (`.txt`)
> **Target Consumers**: `vasn-peg`, `vasn-compiler` (Phase 1 Parameterized AST + Phase 2 Monomorphizer & Hygiene Engine)
> **Scope Focus**: All 6 parameterized assignment forms, `ParameterList` & `DummyGovernor` rules, hygienic instantiation (NOT textual macro expansion!), cycle/recursion termination rules, and 3GPP S1AP container monomorphization.

---

## 1. The 6 Parameterized Assignments (§8.1–§8.2)

Every X.680/X.681 assignment has a parameterized counterpart with a `ParameterList` immediately after the initial reference name:

```ebnf
ParameterizedAssignment ::=
    ParameterizedTypeAssignment
  | ParameterizedValueAssignment
  | ParameterizedValueSetTypeAssignment
  | ParameterizedObjectClassAssignment
  | ParameterizedObjectAssignment
  | ParameterizedObjectSetAssignment

ParameterizedTypeAssignment         ::= typereference        ParameterList                     "::=" Type
ParameterizedValueAssignment        ::= valuereference       ParameterList Type                "::=" Value
ParameterizedValueSetTypeAssignment ::= typereference        ParameterList Type                "::=" ValueSet
ParameterizedObjectClassAssignment  ::= objectclassreference ParameterList                     "::=" ObjectClass
ParameterizedObjectAssignment       ::= objectreference      ParameterList DefinedObjectClass  "::=" Object
ParameterizedObjectSetAssignment    ::= objectsetreference   ParameterList DefinedObjectClass  "::=" ObjectSet
```
- **Unique names (§8.2 Note 1)**: A parameterized name shares the module namespace with normal assignments — you CANNOT define both `Foo ::= ...` and `Foo { T } ::= ...` in the same module.
- **Deferred value validation (§8.2 Note 2)**: Value notation governed by a type parameter (or parameterized type) can only be fully validated **after instantiation**.

---

## 2. `ParameterList`, Governors & `DummyGovernor` (§8.3–§8.13)

### 2.1 Grammar (§8.3)
```ebnf
ParameterList  ::= "{" Parameter "," + "}"
Parameter      ::= ParamGovernor ":" DummyReference | DummyReference
ParamGovernor  ::= Governor | DummyGovernor
Governor       ::= Type | DefinedObjectClass
DummyGovernor  ::= DummyReference
DummyReference ::= Reference
```

### 2.2 Parameter Kind Matrix (§8.3(a)–(c))
| Parameter Form | `ParamGovernor` | Case of `DummyReference` | What It Stands For |
| :--- | :--- | :--- | :--- |
| `T` | **Absent** | Upper-start (`typereference`) | `Type` |
| `C` | **Absent** | ALL-CAPS (`objectclassreference`) | `DefinedObjectClass` |
| `Type : v` or `DT : v` | `Type` or `DummyGovernor` (standing for `Type`) | lower-start (`valuereference`) | `Value` of that type |
| `Type : VS` or `DT : VS` | `Type` or `DummyGovernor` (standing for `Type`) | Upper-start (`typereference`) | `ValueSet` (subtype) of that type |
| `CLASS : obj` or `DC : obj` | `DefinedObjectClass` or `DummyGovernor` (standing for `CLASS`) | lower-start (`objectreference`) | `Object` of that class |
| `CLASS : OS` or `DC : OS` | `DefinedObjectClass` or `DummyGovernor` (standing for `CLASS`) | Upper-start (`objectsetreference`) | `ObjectSet` of that class |

### 2.3 `DummyGovernor` & Well-Formedness Rules (§8.3–§8.13)
1. **Ungoverned `DummyGovernor` (§8.3, §8.9)**: A `DummyGovernor` MUST itself be a `DummyReference` in the same `ParameterList` that has **NO** governor (e.g., `GENERIC-ERROR { ErrorCodeType, ErrorCodeType : ValidErrorCodes }` in Annex A.6). A governor cannot reference another governed dummy parameter (§8.9).
2. **Scope & Shadowing (§8.4)**:
   - Scope = the `ParameterList` itself + everything to the right of `ParameterList` in the assignment.
   - A `DummyReference` **hides** any module/imported `Reference` of the same name.
   - It does **NOT** hide `identifier`s inside `NamedNumberList`, `Enumeration`, or `NamedBitList` (§8.4 Note; X.680 §19.12, §20.11).
3. **Kind Disambiguation (§8.5 & Note)**:
   - All usages of a `DummyReference` must be consistent.
   - Ambiguous uppercase ungoverned dummy (e.g., `FOO`: `Type` vs `DefinedObjectClass`) is resolved by its first usage on the RHS, OR — if forwarded directly as an actual parameter to another parameterized reference — by inspecting that callee's `ParameterList`!
4. **Mandatory Usage (§8.6)**: Every `DummyReference` MUST appear **at least once** in its scope (either in another parameter's `DummyGovernor` or on the RHS). Unused parameters are illegal!
5. **No bare dummy RHS (§8.10)**: The RHS of `::=` shall NOT consist **solely** of a `DummyReference` (e.g., `Id { T } ::= T` is illegal).
6. **No self-dependent governor (§8.11)**: A parameter's governor shall NOT require knowledge of that parameter itself or of the assignment being defined.
7. **Type compatibility (§8.12–§8.13)**: Actual `Value`/`ValueSet` parameters must be compatible with the dummy's governing `Type` (X.680 C.6.2–C.6.3); every value of the governing `Type` must be valid wherever the dummy is used on the RHS (§8.13).

---

## 3. Referencing, Imports/Exports & Instantiation Semantics (§9)

### 3.1 `EXPORTS` / `IMPORTS` Syntax (§9.1)
```ebnf
ParameterizedReference ::= Reference | Reference "{" "}"
```
- Both `ProtocolIE-Container` and `ProtocolIE-Container{}` are valid in `EXPORTS`/`IMPORTS` and have identical meaning (§9.1 Note). 3GPP S1AP consistently writes empty braces `{}` (e.g., `IMPORTS ProtocolIE-Container{}, ProtocolIE-SingleContainer{}, ProtocolExtensionContainer{} FROM S1AP-Containers;`).

### 3.2 Instantiation Grammar (§9.2, §9.5)
```ebnf
ParameterizedType         ::= SimpleDefinedType  ActualParameterList
ParameterizedValue        ::= SimpleDefinedValue ActualParameterList
ParameterizedValueSetType ::= SimpleDefinedType  ActualParameterList
ParameterizedObjectClass  ::= DefinedObjectClass ActualParameterList
ParameterizedObjectSet    ::= DefinedObjectSet   ActualParameterList
ParameterizedObject       ::= DefinedObject      ActualParameterList

SimpleDefinedType  ::= ExternalTypeReference  | typereference
SimpleDefinedValue ::= ExternalValueReference | valuereference

ActualParameterList ::= "{" ActualParameter "," + "}"
ActualParameter ::= Type | Value | ValueSet | DefinedObjectClass | Object | ObjectSet
```
- **Positional Arity (§9.6)**: Exact 1-to-1 positional match between `ActualParameterList` and `ParameterList`.
- **CRITICAL BRACES RULE FOR `ValueSet` & `ObjectSet` ACTUALS (Annex A.5, A.7, A.8)**:
  - Because `ValueSet ::= "{" ElementSetSpecs "}"` (X.680 §16.7) and `ObjectSet ::= "{" ObjectSetSpec "}"` (X.681 §12.3), an `ActualParameter` that is a `ValueSet` or `ObjectSet` **ALWAYS carries its own `{ ... }` INSIDE the `{ ... }` of `ActualParameterList`!**
  - This produces the iconic **double braces `{{ ... }}`** everywhere in 3GPP S1AP:
    ```asn1
    ProtocolIE-Container { { S1SetupRequestIEs } }
    -- Outer { ... } = ActualParameterList (1 parameter)
    -- Inner { S1SetupRequestIEs } = ObjectSet actual parameter!
    ```
  - Omitting the inner braces (`ProtocolIE-Container { S1SetupRequestIEs }`) would syntactically pass a `Type` instead of an `ObjectSet`! (See Annex A.5 Note.)

### 3.3 CRITICAL: Hygiene & Tagging Environment Rule (§9.8)

**Parameterization is NOT textual macro substitution (§9.8 Note)!**

1. **Lexical Scope Hygiene (§9.8)**: All reference names inside an `ActualParameter` resolve in the **caller's** module/scope, NOT the template's module/scope.
2. **Tagging Environment Preservation (§9.8)**: The `TagDefault` (`EXPLICIT`/`IMPLICIT`/`AUTOMATIC TAGS`) applicable to any tags inside an `ActualParameter` is the **caller's** (or actual type's) tagging environment, NOT the template's.
3. **Dummy Parameter Tagging Under `AUTOMATIC TAGS` (§9.8 Example M3 & X.680 §31.2.7(c))**:
   - Inside a template defined in an `AUTOMATIC TAGS` module:
     ```asn1
     M3 DEFINITIONS AUTOMATIC TAGS ::= BEGIN
         T4 { Y } ::= SEQUENCE { a INTEGER, b Y }
         T5 ::= T4 { T1 }
     END
     ```
   - Component `b` has type `Y` (an untagged `DummyReference`). Per X.680 §31.2.7(c), automatic tagging on a `DummyReference` is **ALWAYS `[1] EXPLICIT`** (never `IMPLICIT`), regardless of what concrete type `T1` is later passed for `Y`!
   - *(Note: In PER, tags only affect canonical ordering of `SET` and `CHOICE` and do not appear on the wire; under `AUTOMATIC TAGS`, `[0]`, `[1]`, ... already preserve declaration order, so `EXPLICIT` vs `IMPLICIT` has no wire difference in PER for `SEQUENCE`, `SET`, `CHOICE` — but keeping the rule accurate guarantees conformance for `SET`/`CHOICE` tag-ordering checks!)*

---

## 4. Circularity & Recursion Pitfalls (§8.6–§8.8, Annex A.3)

| Parameterized Assignment Kind | Direct/Indirect Self-Reference Allowed? | Conditions |
| :--- | :--- | :--- |
| `ParameterizedValueAssignment` | **ILLEGAL** (§8.6) | Never permitted |
| `ParameterizedValueSetTypeAssignment` | **ILLEGAL** (§8.6) | Never permitted |
| `ParameterizedObjectAssignment` | **ILLEGAL** (§8.6) | Never permitted |
| `ParameterizedObjectSetAssignment` | **ILLEGAL** (§8.6) | Never permitted |
| `ParameterizedTypeAssignment` | **Permitted** (§8.7–§8.8) | Must satisfy BOTH the **Finiteness Rule (§8.7)** AND **Guarded Cycle Rule (§8.8)** |
| `ParameterizedObjectClassAssignment` | **Permitted** (§8.7–§8.8) | Must satisfy BOTH **§8.7** AND **§8.8** (+ X.681 §9.15) |

### 4.1 Finiteness Rule (§8.7, Annex A.3) — Preventing Infinite Monomorphization!
Along **any** recursive cycle of parameterized references, every `ActualParameter` passed in a recursive call MUST be EITHER:
1. **Solely a bare `DummyReference`** (no wrapping tags, constraints, constructors, or expressions — e.g., `List1 { ElementTypeParam }`), **OR**
2. **Completely free of any `DummyReference`** (e.g., `List1 { INTEGER }`).

- **Valid (Finite, Annex A.3)**:
  ```asn1
  List1 { ElementTypeParam } ::= SEQUENCE {
      elem ElementTypeParam,
      next List1 { ElementTypeParam } OPTIONAL   -- bare dummy -> terminates!
  }
  IntegerList1 ::= List1 { INTEGER }             -- instantiates as self-referential IntegerList1
  ```
- **INVALID (Infinite Expansion, Annex A.3 — MUST REJECT IN COMPILER!)**:
  ```asn1
  List2 { ElementTypeParam } ::= SEQUENCE {
      elem ElementTypeParam,
      next List2 { [0] ElementTypeParam } OPTIONAL -- wraps dummy -> infinite types [0]T, [0][0]T, ...!
  }
  ```

### 4.2 Guarded Cycle Rule (§8.8)
Any circular reference in a `ParameterizedType`, `ParameterizedValueSet`, or `ParameterizedObjectClass` MUST be guarded by:
- Being directly or indirectly marked `OPTIONAL` (or inside a `SEQUENCE OF`/`SET OF` allowing size 0), **OR**
- Passing through a `CHOICE` type having at least one non-circular alternative.

---

## 5. Abstract Syntax Parameters & Variable Constraints (§10)

- An `ABSTRACT-SYNTAX` object may remain parameterized (e.g., `yyy-AS { INTEGER : bound } ABSTRACT-SYNTAX ::= { PDU { {Objs}, bound } IDENTIFIED BY { ... } }`), provided every abstract syntax parameter is used **only** directly/indirectly inside constraints (§10.2).
- Any constraint referencing an abstract syntax parameter is a **variable constraint** (§10.3) — even if algebraically constant like `((1..3) EXCEPT a) | (1..3)`!
- Formally, a variable constraint **does not constrain** the abstract syntax (§10.4) until instantiated by a profile/PICS.

---

## 6. Worked 3GPP S1AP Parameterization & Monomorphization Walkthrough (TS 36.413)

3GPP S1AP (`S1AP-Containers` module) defines 4 core parameterized templates used in **hundreds** of PDUs and IEs:

### 6.1 The 4 S1AP Container Templates
```asn1
-- 1. Sequence of Protocol IEs (most common: every S1AP message body!)
ProtocolIE-Container { S1AP-PROTOCOL-IES : IEsSetParam } ::=
    SEQUENCE (SIZE (0..maxProtocolIEs)) OF
    ProtocolIE-Field {{IEsSetParam}}

ProtocolIE-Field { S1AP-PROTOCOL-IES : IEsSetParam } ::= SEQUENCE {
    id          S1AP-PROTOCOL-IES.&id          ({IEsSetParam}),
    criticality S1AP-PROTOCOL-IES.&criticality ({IEsSetParam}{@id}),
    value       S1AP-PROTOCOL-IES.&Value       ({IEsSetParam}{@id})
}

-- 2. Single Protocol IE wrapper (e.g., E-RABToBeSetupListBearerSUReq elements)
ProtocolIE-SingleContainer { S1AP-PROTOCOL-IES : IEsSetParam } ::=
    ProtocolIE-Field {{IEsSetParam}}

-- 3. Optional Future-Release Extensions on SEQUENCEs
ProtocolExtensionContainer { S1AP-PROTOCOL-EXTENSION : ExtensionSetParam } ::=
    SEQUENCE (SIZE (1..maxProtocolExtensions)) OF
    ProtocolExtensionField {{ExtensionSetParam}}

ProtocolExtensionField { S1AP-PROTOCOL-EXTENSION : ExtensionSetParam } ::= SEQUENCE {
    id             S1AP-PROTOCOL-EXTENSION.&id             ({ExtensionSetParam}),
    criticality    S1AP-PROTOCOL-EXTENSION.&criticality    ({ExtensionSetParam}{@id}),
    extensionValue S1AP-PROTOCOL-EXTENSION.&Extension      ({ExtensionSetParam}{@id})
}

-- 4. Vendor-Specific Private IEs
PrivateIE-Container { S1AP-PRIVATE-IES : IEsSetParam } ::=
    SEQUENCE (SIZE (1..maxPrivateIEs)) OF
    PrivateIE-Field {{IEsSetParam}}

PrivateIE-Field { S1AP-PRIVATE-IES : IEsSetParam } ::= SEQUENCE {
    id          S1AP-PRIVATE-IES.&id          ({IEsSetParam}),
    criticality S1AP-PRIVATE-IES.&criticality ({IEsSetParam}{@id}),
    value       S1AP-PRIVATE-IES.&Value       ({IEsSetParam}{@id})
}
```
*(S1AP also defines `ProtocolIE-ContainerList { INTEGER : lowerBound, INTEGER : upperBound, S1AP-PROTOCOL-IES : IEsSetParam }` and `ProtocolIE-ContainerPair { S1AP-PROTOCOL-IES-PAIR : IEsSetParam }` using the exact same mechanism with integer value + object-set parameters!)*

### 6.2 Concrete Instantiation Trace (`S1SetupRequest`)
```asn1
S1SetupRequest ::= SEQUENCE {
    protocolIEs  ProtocolIE-Container { { S1SetupRequestIEs } },
    ...
}
```
**Phase 2 Monomorphization Steps in `vasn-compiler`**:
1. **Parse call site**: `SimpleDefinedType = ProtocolIE-Container`, `ActualParameterList = [ ObjectSet({ S1SetupRequestIEs }) ]`.
2. **Compute canonical cache key**: `(TemplateId(ProtocolIE-Container), [CanonicalObjectSet(S1SetupRequestIEs)])`.
   - If already in `mono_cache` (or on active recursion stack per §8.7!), reuse its `TypeId` immediately — prevents duplicate `vasn-ir` entries and handles recursive parameterized types cleanly!
3. **Bind parameter environment**: `IEsSetParam -> ResolvedObjectSet(S1SetupRequestIEs)` (preserving caller's module environment per §9.8!).
4. **Instantiate template body**:
   - Evaluates `SEQUENCE (SIZE (0..65535)) OF ProtocolIE-Field {{IEsSetParam}}` (`maxProtocolIEs = 65535`).
   - Recursively monomorphizes `ProtocolIE-Field` with key `(TemplateId(ProtocolIE-Field), [CanonicalObjectSet(S1SetupRequestIEs)])`.
5. **Lower `ProtocolIE-Field<S1SetupRequestIEs>`**:
   - Field `id`: `ProtocolIE-ID` (`INTEGER (0..65535)`), table constraint `{S1SetupRequestIEs}`.
   - Field `criticality`: `Criticality` (`ENUMERATED { reject, ignore, notify }`), component relation `{S1SetupRequestIEs}{@id}`.
   - Field `value`: **OPEN TYPE**, component relation `{S1SetupRequestIEs}{@id}` -> compiles flat sorted `OpenTypeDispatchTable` in `vasn-ir` mapping each IE's `UNIQUE &id` to its `&Value` `TypeId`, with `extensible = true`!
6. **Empty Extension Container Optimization (Common in S1AP!)**:
   - When `ProtocolExtensionContainer { { Foo-ExtIEs } }` is instantiated with an empty extensible set `Foo-ExtIEs S1AP-PROTOCOL-EXTENSION ::= { ... }` (X.681 §12.3), monomorphization still produces a valid `SEQUENCE (SIZE(1..65535)) OF ProtocolExtensionField<Foo-ExtIEs>` whose dispatch table has **0 known entries** and **`extensible = true`** — so unknown future-release extensions decode/skip cleanly via the APER open-type length determinant!
