//! ITU-T X.680–X.683 Abstract Syntax Tree (AST) for `vasn-compiler`.
//!
//! Designed for two-phase compilation (`AGENTS.md §3.1`):
//! - Phase 1 parses modules, types, constraints, parameterization, and `CLASS ... WITH SYNTAX`
//!   declarations into strongly typed AST nodes while preserving balanced token slices
//!   ([`RawTokenSlice`]) for `CLASS` object bodies whose custom syntax is compiled in Phase 2.
//! - Phase 2 resolves cross-module `IMPORTS`, monomorphizes X.683 templates, executes X.681
//!   `WITH SYNTAX` via `vasn_peg::SyntaxProgram`, and lowers everything into `vasn_ir`.

use std::fmt;

use vasn_peg::{ByteSpan, TokenSpan};

use crate::lexer::Token;

/// Signed arbitrary-precision integer literal supporting full `i128` range (including `u64::MAX`,
/// e.g. `18446744073709551615` in 3GPP S1AP `E-RABUsageReportItem`) plus lossless string fallback
/// for integers exceeding `i128`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum IntLiteral {
    /// Fits in signed 128-bit two's complement (`-2^127..=2^127-1`).
    I128(i128),
    /// Exceeds `i128` bounds; stored as normalized decimal string (optional leading `-`).
    Big(String),
}

impl IntLiteral {
    /// Constructs an [`IntLiteral`] from a sign flag and unsigned decimal digit string.
    pub fn from_signed_digits(negative: bool, digits: &str) -> Self {
        let combined = if negative {
            let mut s = String::with_capacity(digits.len() + 1);
            s.push('-');
            s.push_str(digits);
            s
        } else {
            digits.to_owned()
        };
        match combined.parse::<i128>() {
            Ok(v) => Self::I128(v),
            Err(_) => Self::Big(combined),
        }
    }

    /// Returns the `i128` value if it fits in 128 bits.
    #[inline]
    pub const fn as_i128(&self) -> Option<i128> {
        match self {
            Self::I128(v) => Some(*v),
            Self::Big(_) => None,
        }
    }
}

impl fmt::Display for IntLiteral {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::I128(v) => write!(f, "{v}"),
            Self::Big(s) => f.write_str(s),
        }
    }
}

/// Balanced delimiter-enclosed token slice captured in Phase 1 via `vasn_peg::recover_balanced`.
///
/// `tokens` contains the **interior** tokens (excluding the outermost opening and closing
/// delimiters `{` / `}`), ready to be passed straight into `vasn_peg::TokenCursor::new` and
/// `vasn_peg::SyntaxProgram::execute` during Phase 2.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawTokenSlice {
    /// Interior tokens between the outermost `{` and `}`.
    pub tokens: Vec<Token>,
    /// Inclusive token-index span of the outer `{ ... }` in the module token stream.
    pub token_span: TokenSpan,
    /// Inclusive source byte span covering `{ ... }`.
    pub span: ByteSpan,
}

/// Possibly module-qualified reference (`Symbol` or `ModuleName.Symbol`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct DefinedRef {
    /// Optional qualifying module reference (`External*Reference`).
    pub module: Option<String>,
    /// Symbol name.
    pub name: String,
    /// Source byte span.
    pub span: ByteSpan,
}

// ============================================================================
// Module Header, Exports & Imports (X.680 §13–§16)
// ============================================================================

/// Parsed ASN.1 module definition (`ModuleDefinition`, X.680 §13.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModuleDef {
    /// Module reference name.
    pub name: String,
    /// Optional definitive OID (and optional IRI) in the module header.
    pub definitive_id: Option<DefinitiveId>,
    /// Optional `EncodingReferenceDefault` (e.g. `TAG`, `PER`, `XER`).
    pub encoding_reference_default: Option<String>,
    /// Module tagging default (`EXPLICIT TAGS` when omitted, per X.680 §13.2).
    pub tag_default: TagDefault,
    /// Whether `EXTENSIBILITY IMPLIED` is present in the module header (X.680 §13.4).
    pub extensibility_implied: bool,
    /// Module `EXPORTS` specification (X.680 §13.13–§13.14).
    pub exports: Exports,
    /// Module `IMPORTS` clauses (X.680 §13.16).
    pub imports: Vec<ImportFromModule>,
    /// Top-level assignments inside `BEGIN ... END`.
    pub assignments: Vec<Assignment>,
    /// Full module source byte span.
    pub span: ByteSpan,
}

/// Module header `DefinitiveIdentification` (X.680 §13.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DefinitiveId {
    /// Definitive OID arc components inside `{ ... }`.
    pub oid: Vec<OidComponent>,
    /// Optional IRI string following the definitive OID.
    pub iri: Option<String>,
    /// Source byte span.
    pub span: ByteSpan,
}

/// Component of an `OBJECT IDENTIFIER` value or module `DefinitiveOID` (X.680 §32).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OidComponent {
    /// `name (number)` form (e.g. `itu-t (0)`).
    NameAndNumber {
        /// Identifier name.
        name: String,
        /// Arc number.
        number: IntLiteral,
        /// Source byte span.
        span: ByteSpan,
    },
    /// `name (definedValue)` form.
    NameAndDefinedValue {
        /// Identifier name.
        name: String,
        /// Referenced integer value.
        value: DefinedRef,
        /// Source byte span.
        span: ByteSpan,
    },
    /// Numeric arc (`NumberForm`).
    Number(IntLiteral, ByteSpan),
    /// Bare identifier or `DefinedValue` (`NameForm` / `DefinedValue`).
    NameOrRef(DefinedRef),
}

/// Module-level tagging mode (X.680 §13.2–§13.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum TagDefault {
    /// `EXPLICIT TAGS` (the X.680 §13.2 default when omitted).
    #[default]
    Explicit,
    /// `IMPLICIT TAGS`.
    Implicit,
    /// `AUTOMATIC TAGS` (standard in 3GPP S1AP / LTE RRC / NR RRC).
    Automatic,
}

/// Module `EXPORTS` clause (X.680 §13.13–§13.14).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Exports {
    /// Omitted `EXPORTS` or `EXPORTS ALL;` — exports all symbols.
    All,
    /// Explicit symbol list (`EXPORTS ;` produces an empty `Vec`, exporting nothing).
    Symbols(Vec<SymbolRef>),
}

/// Exported or imported symbol reference (`Symbol`, X.680 §13.13, X.683 §9.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SymbolRef {
    /// Symbol identifier.
    pub name: String,
    /// `true` when followed by `{}` (`ParameterizedReference`, X.683 §9.1).
    pub is_parameterized: bool,
    /// Source byte span.
    pub span: ByteSpan,
}

/// One `SymbolList FROM GlobalModuleReference SelectionOption` group inside `IMPORTS`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportFromModule {
    /// Imported symbols.
    pub symbols: Vec<SymbolRef>,
    /// Source module name.
    pub module: String,
    /// Optional `AssignedIdentifier` (OID or defined value) identifying the source module.
    pub assigned_id: Option<AssignedIdentifier>,
    /// Optional `WITH SUCCESSORS` / `WITH DESCENDANTS` clause (X.680 §13.1).
    pub selection: Option<SelectionOption>,
    /// Source byte span.
    pub span: ByteSpan,
}

/// Optional module identifier in `GlobalModuleReference` (X.680 §13.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AssignedIdentifier {
    /// Definitive OID `{ ... }`.
    Oid(Vec<OidComponent>, ByteSpan),
    /// Referenced OID value.
    DefinedValue(DefinedRef),
}

/// Optional `SelectionOption` on an `IMPORTS` clause (X.680 §13.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SelectionOption {
    /// `WITH SUCCESSORS`
    WithSuccessors,
    /// `WITH DESCENDANTS`
    WithDescendants,
}

// ============================================================================
// Top-Level Assignments (X.680 §16, X.681 §9/§11/§12, X.683 §8)
// ============================================================================

/// Top-level ASN.1 assignment inside `BEGIN ... END`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Assignment {
    /// `TypeName [ParameterList] ::= Type` (or simple `CLASS` alias resolved in Phase 2).
    Type(TypeAssignment),
    /// `CLASS-NAME [ParameterList] ::= CLASS { ... } [WITH SYNTAX { ... }]`.
    ObjectClass(ObjectClassAssignment),
    /// `valueOrObjName [ParameterList] Governor ::= Value | { RawSyntaxTokens }`.
    ValueOrObject(ValueOrObjectAssignment),
    /// `SetName [ParameterList] Governor ::= { ObjectSetSpec | ElementSetSpecs }`.
    ValueSetOrObjectSet(SetAssignment),
}

/// Type assignment (X.680 §16.1, X.683 §8.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypeAssignment {
    /// Assigned type name.
    pub name: String,
    /// Optional X.683 formal parameter list.
    pub params: Option<ParameterList>,
    /// Assigned type expression.
    pub ty: Type,
    /// Source byte span.
    pub span: ByteSpan,
}

/// Information Object Class assignment (X.681 §9.1, X.683 §8.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObjectClassAssignment {
    /// Assigned ALL-CAPS class name.
    pub name: String,
    /// Optional X.683 formal parameter list.
    pub params: Option<ParameterList>,
    /// Class definition or reference.
    pub class: ObjectClass,
    /// Source byte span.
    pub span: ByteSpan,
}

/// Value assignment (X.680 §16.2) or Information Object assignment (X.681 §11.1).
///
/// Phase 1 cannot always distinguish an ALL-CAPS `Type` from an ALL-CAPS `CLASS`; when the RHS is
/// a braced `{ ... }` block whose governor may be a `CLASS`, it is captured as
/// [`ValueOrRawObject::RawBraced`] for Phase 2 resolution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValueOrObjectAssignment {
    /// Lowercase-initial value or object name.
    pub name: String,
    /// Optional X.683 formal parameter list.
    pub params: Option<ParameterList>,
    /// Governing `Type` or `DefinedObjectClass`.
    pub governor: Type,
    /// Parsed ASN.1 value or Phase 1 balanced token capture of a `CLASS` object body.
    pub value: ValueOrRawObject,
    /// Source byte span.
    pub span: ByteSpan,
}

/// RHS of a value/object assignment or class field `DEFAULT`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ValueOrRawObject {
    /// Standard parsed ASN.1 value expression.
    Value(Value),
    /// Balanced `{ ... }` token capture for Phase 2 `WITH SYNTAX` / `DefaultSyntax` parsing.
    RawBraced(RawTokenSlice),
}

/// ValueSetTypeAssignment (X.680 §16.6) or ObjectSetAssignment (X.681 §12.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetAssignment {
    /// Uppercase-initial value-set or object-set name.
    pub name: String,
    /// Optional X.683 formal parameter list.
    pub params: Option<ParameterList>,
    /// Governing `Type` or `DefinedObjectClass`.
    pub governor: Type,
    /// Parsed set body (with raw tokens preserved for Phase 2 disambiguation).
    pub body: SetAssignmentBody,
    /// Source byte span.
    pub span: ByteSpan,
}

/// Parsed body of a [`SetAssignment`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SetAssignmentBody {
    /// Parsed as an X.681 `ObjectSet` (inline `{ ... }` objects captured as [`RawTokenSlice`]),
    /// with full raw interior tokens also preserved.
    ObjectSet {
        /// Structured object set specification.
        spec: ObjectSetSpec,
        /// Full balanced `{ ... }` interior tokens.
        raw: RawTokenSlice,
    },
    /// Parsed as an X.680 `ValueSet` (`ElementSetSpecs`) when the governor is unambiguously a
    /// built-in or constructed `Type`.
    ValueSet {
        /// Structured subtype element set specification.
        spec: ElementSetSpecs,
        /// Full balanced `{ ... }` interior tokens.
        raw: RawTokenSlice,
    },
}

// ============================================================================
// X.683 Parameterization (§8–§9)
// ============================================================================

/// Formal `ParameterList ::= "{" Parameter "," + "}"` (X.683 §8.3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParameterList {
    /// Ordered formal parameters.
    pub params: Vec<Parameter>,
    /// Source byte span covering `{ ... }`.
    pub span: ByteSpan,
}

/// Single formal parameter (`[ParamGovernor ":"] DummyReference`, X.683 §8.3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Parameter {
    /// Optional governing `Type`, `DefinedObjectClass`, or `DummyGovernor`.
    pub governor: Option<Type>,
    /// Formal parameter name (`DummyReference`).
    pub dummy_ref: String,
    /// Source byte span.
    pub span: ByteSpan,
}

/// Instantiation `ActualParameterList ::= "{" ActualParameter "," + "}"` (X.683 §9.5).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActualParameterList {
    /// Ordered actual arguments.
    pub params: Vec<ActualParameter>,
    /// Source byte span covering `{ ... }`.
    pub span: ByteSpan,
}

/// Single actual argument in an X.683 instantiation (X.683 §9.5).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActualParameter {
    /// Braced `{ ... }` actual parameter (e.g. `{{ IEsSetParam }}` object set, value set, or
    /// inline object). Preserves structured `ObjectSetSpec` when parseable plus full raw tokens.
    Braced {
        /// Structured object set when the braces match `ObjectSetSpec`.
        object_set: Option<ObjectSetSpec>,
        /// Balanced interior tokens between `{` and `}`.
        raw: RawTokenSlice,
    },
    /// Type or `DefinedObjectClass` actual parameter.
    Type(Type),
    /// Value or `DefinedObject` actual parameter.
    Value(Value),
}

// ============================================================================
// Types (X.680 §17–§48, X.681 §14–§15)
// ============================================================================

/// ASN.1 type expression with zero or more stacked constraints (`Type Constraint*`, X.680 §49).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Type {
    /// Underlying unconstrained (or `TypeWithConstraint`) type kind.
    pub kind: TypeKind,
    /// Zero or more trailing constraints attached to this type.
    pub constraints: Vec<Constraint>,
    /// Source byte span.
    pub span: ByteSpan,
}

/// Built-in, constructed, referenced, tagged, and IOC field type variants.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TypeKind {
    /// `BOOLEAN` (X.680 §18).
    Boolean,
    /// `INTEGER` with optional `NamedNumberList` (X.680 §19).
    Integer {
        /// Optional named integer constants `{ name(val), ... }`.
        named_numbers: Vec<NamedNumber>,
    },
    /// `ENUMERATED { ... }` (X.680 §20).
    Enumerated(EnumeratedType),
    /// `REAL` (X.680 §21).
    Real,
    /// `BIT STRING` with optional `NamedBitList` (X.680 §22).
    BitString {
        /// Optional named bit positions `{ bit0(0), ... }`.
        named_bits: Vec<NamedNumber>,
    },
    /// `OCTET STRING` (X.680 §23).
    OctetString,
    /// `NULL` (X.680 §24).
    Null,
    /// `OBJECT IDENTIFIER` (X.680 §32).
    ObjectIdentifier,
    /// `RELATIVE-OID` (X.680 §33).
    RelativeOid,
    /// `OID-IRI` (X.680 §34).
    OidIri,
    /// `RELATIVE-OID-IRI` (X.680 §35).
    RelativeOidIri,
    /// `EXTERNAL` (X.680 §37).
    External,
    /// `EMBEDDED PDV` (X.680 §36).
    EmbeddedPdv,
    /// `CHARACTER STRING` (X.680 §44).
    CharacterString,
    /// Restricted character string or useful time/descriptor string (X.680 §41, §46–§48).
    RestrictedString(RestrictedStringKind),
    /// `SEQUENCE { ... }` (X.680 §25).
    Sequence(ComponentTypeLists),
    /// `SET { ... }` (X.680 §27).
    Set(ComponentTypeLists),
    /// `SEQUENCE [(Constraint) | SIZE(...)] OF [id] Type` (X.680 §26, §49.5).
    SequenceOf(SequenceOfType),
    /// `SET [(Constraint) | SIZE(...)] OF [id] Type` (X.680 §28, §49.5).
    SetOf(SequenceOfType),
    /// `CHOICE { ... }` (X.680 §29).
    Choice(AlternativeTypeLists),
    /// `identifier "<" Type` selection type (X.680 §30).
    Selection {
        /// Selected alternative identifier.
        identifier: String,
        /// Target `CHOICE` type.
        choice_type: Box<Type>,
    },
    /// `[class number] [IMPLICIT | EXPLICIT] Type` (X.680 §31.2).
    Tagged {
        /// ASN.1 tag specification.
        tag: Tag,
        /// Optional explicit/implicit tagging override.
        mode: Option<TagMode>,
        /// Tagged inner type.
        inner: Box<Type>,
    },
    /// `[EncodingReference EncodingInstruction] Type` (X.680 §31.3).
    EncodingPrefixed {
        /// Encoding reference (e.g. `XER`).
        encoding_ref: String,
        /// Raw instruction tokens inside `[...]`.
        instruction: Vec<Token>,
        /// Prefixed inner type.
        inner: Box<Type>,
    },
    /// `DefinedType` or `ParameterizedType` (X.680 §14, X.683 §9.2).
    Defined {
        /// Target type (or module-qualified type).
        target: DefinedRef,
        /// Optional X.683 actual parameter list.
        params: Option<ActualParameterList>,
    },
    /// `ObjectClassFieldType` (`CLASS.&field`, X.681 §14) or `TypeFromObject` (`obj.&Type`, §15).
    ObjectClassField {
        /// Referenced class or object.
        target: DefinedRef,
        /// Optional actual parameters on the class/object.
        params: Option<ActualParameterList>,
        /// Chain of `.&field` references (each includes leading `&`).
        field_path: Vec<String>,
    },
    /// `INSTANCE OF DefinedObjectClass` (X.681 Annex C).
    InstanceOf {
        /// Referenced object class (derived from `TYPE-IDENTIFIER`).
        class_ref: DefinedRef,
    },
}

/// Restricted character string and useful built-in string types (X.680 §41, §46–§48).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[allow(missing_docs)]
pub enum RestrictedStringKind {
    NumericString,
    PrintableString,
    TeletexString,
    T61String,
    VideotexString,
    Ia5String,
    GraphicString,
    VisibleString,
    Iso646String,
    GeneralString,
    UniversalString,
    BmpString,
    Utf8String,
    ObjectDescriptor,
    UtcTime,
    GeneralizedTime,
    Time,
    Date,
    TimeOfDay,
    DateTime,
    Duration,
}

/// Named integer or named bit item (`identifier "(" SignedNumber | DefinedValue ")"`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamedNumber {
    /// Item identifier.
    pub name: String,
    /// Numeric value or referenced constant.
    pub value: NamedNumberValue,
    /// Source byte span.
    pub span: ByteSpan,
}

/// Value inside a [`NamedNumber`] or [`EnumItem`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NamedNumberValue {
    /// Explicit signed integer literal.
    Literal(IntLiteral),
    /// Reference to a defined integer value.
    Defined(DefinedRef),
}

/// `ENUMERATED { ... }` type body (X.680 §20).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnumeratedType {
    /// Extension root items.
    pub root: Vec<EnumItem>,
    /// Whether `...` extension marker is present.
    pub extensible: bool,
    /// Optional `!` exception specification attached to `...`.
    pub exception: Option<ExceptionSpec>,
    /// Additional enumeration items after `...`.
    pub additional: Vec<EnumItem>,
}

/// Single item in an `ENUMERATED` type (`identifier` or `NamedNumber`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnumItem {
    /// Enumeration identifier.
    pub name: String,
    /// Optional explicit integer value.
    pub value: Option<NamedNumberValue>,
    /// Source byte span.
    pub span: ByteSpan,
}

/// `SEQUENCE` / `SET` component lists including extensions and trailing root (X.680 §25, §27).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ComponentTypeLists {
    /// Root components before the first `...` (or all components if inextensible).
    pub root_before: Vec<ComponentType>,
    /// Whether an extension marker `...` is present.
    pub extensible: bool,
    /// Optional `!` exception specification attached to the extension marker.
    pub exception: Option<ExceptionSpec>,
    /// Extension additions (individual components and `[[ ... ]]` version groups).
    pub extensions: Vec<ExtensionAddition>,
    /// Whether a closing `, ...` extension end marker is present.
    pub has_second_ellipsis: bool,
    /// Trailing root components after `, ...` (X.680 §25.1 alt 3 & 4).
    pub root_after: Vec<ComponentType>,
}

/// One entry in `ExtensionAdditionList` (X.680 §25.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExtensionAddition {
    /// Single component extension addition.
    Component(Box<ComponentType>),
    /// `ExtensionAdditionGroup ::= "[[" VersionNumber ComponentTypeList "]]"`.
    Group {
        /// Optional version number (`2:`, `3:`, ...).
        version: Option<IntLiteral>,
        /// Components inside this version group.
        components: Vec<ComponentType>,
        /// Source byte span covering `[[ ... ]]`.
        span: ByteSpan,
    },
}

/// Single `ComponentType` inside `SEQUENCE` or `SET` (X.680 §25.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ComponentType {
    /// `identifier Type [OPTIONAL | DEFAULT Value]`.
    Named {
        /// Field identifier.
        name: String,
        /// Field type.
        ty: Type,
        /// Presence / default modifier.
        modifier: ComponentModifier,
        /// Source byte span.
        span: ByteSpan,
    },
    /// `COMPONENTS OF Type` (X.680 §25.5).
    ComponentsOf {
        /// Referenced `SEQUENCE` or `SET` type.
        ty: Type,
        /// Source byte span.
        span: ByteSpan,
    },
}

/// Presence modifier on a named `SEQUENCE`/`SET` component.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ComponentModifier {
    /// Mandatory component.
    Required,
    /// `OPTIONAL` component.
    Optional,
    /// `DEFAULT Value` component.
    Default(Value),
}

/// `SEQUENCE OF` / `SET OF` body including optional `TypeWithConstraint` (X.680 §26, §28, §49.5).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SequenceOfType {
    /// Optional container-level constraint (`SEQUENCE (Constraint) OF` or `SEQUENCE SIZE(...) OF`).
    pub constraint: Option<Box<Constraint>>,
    /// Optional element `identifier` (`SEQUENCE OF id Type`, X.680 §26.1).
    pub element_name: Option<String>,
    /// Element type.
    pub element: Box<Type>,
}

/// `CHOICE { ... }` alternative lists (X.680 §29).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AlternativeTypeLists {
    /// Root alternatives.
    pub root: Vec<NamedType>,
    /// Whether `...` extension marker is present.
    pub extensible: bool,
    /// Optional `!` exception specification.
    pub exception: Option<ExceptionSpec>,
    /// Extension addition alternatives (named alternatives or `[[ ... ]]` groups).
    pub extensions: Vec<ExtensionAdditionAlternative>,
    /// Whether a closing `, ...` extension end marker is present.
    pub has_second_ellipsis: bool,
}

/// One entry in `ExtensionAdditionAlternativesList` (X.680 §29.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExtensionAdditionAlternative {
    /// Single named alternative.
    Named(NamedType),
    /// `ExtensionAdditionAlternativesGroup ::= "[[" VersionNumber AlternativeTypeList "]]"`.
    Group {
        /// Optional version number (`2:`, ...).
        version: Option<IntLiteral>,
        /// Alternatives inside this version group.
        alternatives: Vec<NamedType>,
        /// Source byte span covering `[[ ... ]]`.
        span: ByteSpan,
    },
}

/// `NamedType ::= identifier Type` (X.680 §17.5).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamedType {
    /// Identifier name.
    pub name: String,
    /// Field or alternative type.
    pub ty: Type,
    /// Source byte span.
    pub span: ByteSpan,
}

/// Tag bracket specification (`"[" [EncodingRef ":"] [Class] ClassNumber "]"`, X.680 §31.2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tag {
    /// Optional encoding reference prefix inside tag brackets.
    pub encoding_ref: Option<String>,
    /// Tag class (`None` denotes context-specific).
    pub class: Option<TagClass>,
    /// Tag number or defined value.
    pub number: NamedNumberValue,
    /// Source byte span.
    pub span: ByteSpan,
}

/// Explicit tag class keyword (X.680 §31.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TagClass {
    /// `UNIVERSAL`
    Universal,
    /// `APPLICATION`
    Application,
    /// `PRIVATE`
    Private,
}

/// Tagging mode override keyword (X.680 §31.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TagMode {
    /// `IMPLICIT`
    Implicit,
    /// `EXPLICIT`
    Explicit,
}

// ============================================================================
// Constraints (X.680 §49–§53, X.682 §6–§11)
// ============================================================================

/// Parenthesized constraint (`"(" ConstraintSpec [ExceptionSpec] ")"`, X.680 §49.6).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Constraint {
    /// Constraint body.
    pub spec: ConstraintSpec,
    /// Optional `!` exception specification (X.680 §53).
    pub exception: Option<ExceptionSpec>,
    /// Source byte span.
    pub span: ByteSpan,
}

/// Constraint specification variants (X.680 §49.6, X.682 §6–§11).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConstraintSpec {
    /// X.680 subtype constraint (`ElementSetSpecs`).
    Subtype(ElementSetSpecs),
    /// X.682 §10.3 `SimpleTableConstraint ::= ObjectSet` (`({Set})`).
    SimpleTable(ObjectSet),
    /// X.682 §10.7 `ComponentRelationConstraint ::= "{" DefinedObjectSet "}" "{" AtNotation,+ "}"`.
    ComponentRelation {
        /// Constraining object set inside the first `{ ... }`.
        object_set: ObjectSet,
        /// One or more `@` / `@.` component references inside the second `{ ... }`.
        at_notations: Vec<AtNotation>,
    },
    /// X.682 §11 `ContentsConstraint ::= CONTAINING Type | ENCODED BY Value | CONTAINING Type ENCODED BY Value`.
    Contents {
        /// Inner `Type` after `CONTAINING`, if present.
        containing: Option<Box<Type>>,
        /// Encoding OID `Value` after `ENCODED BY`, if present.
        encoded_by: Option<Box<Value>>,
    },
    /// X.682 §9 `UserDefinedConstraint ::= CONSTRAINED BY "{" ... "}"`.
    UserDefined {
        /// Balanced interior tokens inside `CONSTRAINED BY { ... }`.
        raw_params: RawTokenSlice,
    },
}

/// `ElementSetSpecs` with optional extension marker and additional element set (X.680 §50.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ElementSetSpecs {
    /// Root element set expression.
    pub root: ElementSetSpec,
    /// Whether `, ...` extension marker is present.
    pub extensible: bool,
    /// Optional additional element set after `, ... ,`.
    pub additional: Option<ElementSetSpec>,
    /// Source byte span.
    pub span: ByteSpan,
}

/// Subtype set-algebra expression (`|`/`UNION`, `^`/`INTERSECTION`, `EXCEPT`, `ALL EXCEPT`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ElementSetSpec {
    /// Union (`a | b | ...` or `a UNION b`).
    Union(Vec<ElementSetSpec>),
    /// Intersection (`a ^ b ^ ...` or `a INTERSECTION b`).
    Intersection(Vec<ElementSetSpec>),
    /// Exclusion (`base EXCEPT excluded`).
    Except {
        /// Base set.
        base: Box<ElementSetSpec>,
        /// Excluded set.
        excluded: Box<ElementSetSpec>,
    },
    /// `ALL EXCEPT excluded` (X.680 §50.1).
    AllExcept(Box<ElementSetSpec>),
    /// Atomic subtype element.
    Element(Box<SubtypeElement>),
}

/// Atomic subtype element (X.680 §51).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SubtypeElement {
    /// `SingleValue ::= Value` (§51.2).
    SingleValue(Value),
    /// `ValueRange ::= LowerEndpoint ".." UpperEndpoint` (§51.4).
    ValueRange {
        /// Lower bound (`MIN` or `Value`).
        lower: RangeEndpoint,
        /// `true` for `<..` exclusive lower bound.
        lower_exclusive: bool,
        /// Upper bound (`MAX` or `Value`).
        upper: RangeEndpoint,
        /// `true` for `..<` exclusive upper bound.
        upper_exclusive: bool,
        /// Source byte span.
        span: ByteSpan,
    },
    /// `SIZE Constraint` (§51.5).
    Size(Box<Constraint>),
    /// `FROM Constraint` (`PermittedAlphabet`, §51.7).
    PermittedAlphabet(Box<Constraint>),
    /// `WITH COMPONENT Constraint` (§51.8.1).
    WithComponent(Box<Constraint>),
    /// `WITH COMPONENTS { ["...",] NamedConstraint,+ }` (§51.8.4).
    WithComponents {
        /// `true` when starting with `...,` (partial specification, §51.8.7).
        partial: bool,
        /// Component constraints.
        components: Vec<NamedConstraint>,
        /// Source byte span.
        span: ByteSpan,
    },
    /// `PATTERN Value` (§51.9).
    Pattern(Value),
    /// `[INCLUDES] Type` (`ContainedSubtype`, §51.3, or `TypeConstraint`, §51.6).
    ContainedSubtype {
        /// `true` if `INCLUDES` keyword was explicitly written.
        includes: bool,
        /// Referenced/included type.
        ty: Box<Type>,
    },
    /// Parenthesized `ElementSetSpec` (`"(" ElementSetSpec ")"`).
    Parenthesized(Box<ElementSetSpec>),
}

/// Endpoint of a [`SubtypeElement::ValueRange`] (X.680 §51.4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RangeEndpoint {
    /// `MIN`
    Min,
    /// `MAX`
    Max,
    /// Concrete value expression.
    Value(Value),
}

/// Single component constraint inside `WITH COMPONENTS { ... }` (X.680 §51.8.4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamedConstraint {
    /// Target component/alternative identifier.
    pub name: String,
    /// Optional value constraint `( ... )`.
    pub constraint: Option<Constraint>,
    /// Optional `PRESENT` / `ABSENT` / `OPTIONAL` presence constraint.
    pub presence: Option<PresenceConstraint>,
    /// Source byte span.
    pub span: ByteSpan,
}

/// Presence keyword inside `WITH COMPONENTS` (X.680 §51.8.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PresenceConstraint {
    /// `PRESENT`
    Present,
    /// `ABSENT`
    Absent,
    /// `OPTIONAL`
    Optional,
}

/// Component relation reference (`@id`, `@.id`, `@..id`, `@...id`, X.682 §10.7–§10.10).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AtNotation {
    /// Whether this starts at the outermost enclosing container or walks up from the innermost.
    pub scope: AtScope,
    /// Dot-separated component identifier path (`ComponentIdList`).
    pub path: Vec<String>,
    /// Source byte span.
    pub span: ByteSpan,
}

/// Scoping rule for an [`AtNotation`] (X.682 §10.10).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AtScope {
    /// `@id` (no dot after `@`): outermost textually enclosing `SET`/`SEQUENCE`/`CHOICE`.
    Outermost,
    /// `@.` + `up_levels` additional dots: start at innermost `SET`/`SEQUENCE` and walk up
    /// `up_levels` enclosing constructions (`@.id` => `0`, `@..id` => `1`, `@...id` => `2`, ...).
    Relative {
        /// Number of enclosing constructions to walk upward from the innermost `SET`/`SEQUENCE`.
        up_levels: u32,
    },
}

/// Exception marker specification (`"!" (SignedNumber | DefinedValue | Type ":" Value)`, X.680 §53).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExceptionSpec {
    /// `! 42` or `! -1`
    SignedNumber(IntLiteral, ByteSpan),
    /// `! someConst`
    DefinedValue(DefinedRef),
    /// `! Type : Value`
    TypedValue {
        /// Exception type.
        ty: Box<Type>,
        /// Exception value.
        value: Box<Value>,
        /// Source byte span.
        span: ByteSpan,
    },
}

// ============================================================================
// Information Object Classes & Object Sets (X.681 §9–§12)
// ============================================================================

/// X.681 `ObjectClass` expression (§9.2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ObjectClass {
    /// Inline `CLASS { FieldSpec,+ } [WITH SYNTAX { ... }]` definition.
    Defn(ObjectClassDefn),
    /// Reference to an existing (possibly parameterized) class.
    Defined {
        /// Target class name.
        target: DefinedRef,
        /// Optional actual parameters.
        params: Option<ActualParameterList>,
        /// Source byte span.
        span: ByteSpan,
    },
}

/// Inline `CLASS { ... } [WITH SYNTAX { ... }]` definition (X.681 §9.3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObjectClassDefn {
    /// Ordered class field specifications.
    pub fields: Vec<FieldSpec>,
    /// Optional `WITH SYNTAX` grammar specification (X.681 §10).
    pub with_syntax: Option<Vec<SyntaxTokenOrGroup>>,
    /// Source byte span.
    pub span: ByteSpan,
}

/// Single `FieldSpec` inside `CLASS { ... }` (X.681 §9.4–§9.12).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldSpec {
    /// Field reference name including leading `&` (e.g. `&id`, `&Value`).
    pub name: String,
    /// `true` if `&Upper...`, `false` if `&lower...`.
    pub is_upper: bool,
    /// Field specification kind.
    pub kind: FieldSpecKind,
    /// Source byte span.
    pub span: ByteSpan,
}

/// Detailed specification of a `CLASS` field (X.681 §9.5–§9.12).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FieldSpecKind {
    /// Type field: `&TypeField [OPTIONAL | DEFAULT Type]` (§9.5).
    TypeField {
        /// Whether `OPTIONAL` is present.
        optional: bool,
        /// Optional `DEFAULT Type`.
        default: Option<Type>,
    },
    /// Fixed-type value/value-set field OR object/object-set link field (§9.6, §9.9, §9.11, §9.12).
    ///
    /// Phase 2 disambiguates value/value-set vs object/object-set once `governor` is resolved in
    /// the symbol table.
    GovernedField {
        /// Governing `Type` or `DefinedObjectClass`.
        governor: Type,
        /// `UNIQUE` keyword (valid on fixed-type value fields, §9.6–§9.7).
        unique: bool,
        /// Whether `OPTIONAL` is present.
        optional: bool,
        /// Optional `DEFAULT` value/object/set.
        default: Option<ValueOrRawObject>,
    },
    /// Variable-type value or value-set field governed by another field name (`&TypeField` or
    /// `&link.&TypeField`, §9.8, §9.10).
    VariableField {
        /// Field name chain (each includes leading `&`).
        field_path: Vec<String>,
        /// Whether `OPTIONAL` is present.
        optional: bool,
        /// Optional `DEFAULT` value/value-set.
        default: Option<ValueOrRawObject>,
    },
}

/// Element of a `WITH SYNTAX { ... }` specification (X.681 §10.5).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyntaxTokenOrGroup {
    /// Required literal `word` or `","`.
    Literal(String, ByteSpan),
    /// Required `PrimitiveFieldName` (including leading `&`).
    Field(String, ByteSpan),
    /// Optional syntax group `[ TokenOrGroupSpec+ ]`.
    OptionalGroup(Vec<SyntaxTokenOrGroup>, ByteSpan),
}

/// Braced X.681 `ObjectSet ::= "{" ObjectSetSpec "}"` (§12.3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObjectSet {
    /// Structured object set specification.
    pub spec: ObjectSetSpec,
    /// Raw balanced interior tokens preserved for Phase 2.
    pub raw: RawTokenSlice,
    /// Source byte span covering `{ ... }`.
    pub span: ByteSpan,
}

/// X.681 §12.3 `ObjectSetSpec` supporting empty extensible `{ ... }`, root, and extensions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObjectSetSpec {
    /// Root object set expression (`None` for `{ ... }` or `{ ..., additional }`).
    pub root: Option<ObjectSetExpr>,
    /// Whether `...` extension marker is present.
    pub extensible: bool,
    /// Additional object set expression after `...,`.
    pub additional: Option<ObjectSetExpr>,
    /// Source byte span.
    pub span: ByteSpan,
}

/// Set algebra expression over information objects and object sets (X.681 §12.4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ObjectSetExpr {
    /// Union (`a | b | ...` or `a UNION b`).
    Union(Vec<ObjectSetExpr>),
    /// Intersection (`a ^ b ^ ...` or `a INTERSECTION b`).
    Intersection(Vec<ObjectSetExpr>),
    /// Exclusion (`base EXCEPT excluded`).
    Except {
        /// Base object set.
        base: Box<ObjectSetExpr>,
        /// Excluded object set.
        excluded: Box<ObjectSetExpr>,
    },
    /// Atomic object or object-set element.
    Element(ObjectSetElement),
}

/// Atomic element inside an [`ObjectSetExpr`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ObjectSetElement {
    /// Inline `{ ... }` object definition captured for Phase 2 `WITH SYNTAX`/`DefaultSyntax`.
    InlineObject(RawTokenSlice),
    /// Reference to a `DefinedObject`, `DefinedObjectSet`, `ParameterizedObject[Set]`, or
    /// `Object[Set]FromObjects` (`ref.&field`).
    Defined {
        /// Target reference.
        target: DefinedRef,
        /// Optional actual parameters.
        params: Option<ActualParameterList>,
        /// Optional `.&field` extraction chain.
        field_path: Vec<String>,
        /// Source byte span.
        span: ByteSpan,
    },
    /// Parenthesized sub-expression `( ObjectSetExpr )`.
    Parenthesized(Box<ObjectSetExpr>),
}

// ============================================================================
// Values (X.680 §18–§48)
// ============================================================================

/// Parsed ASN.1 value notation expression.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Value {
    /// Value variant.
    pub kind: ValueKind,
    /// Source byte span.
    pub span: ByteSpan,
}

/// Variants of ASN.1 basic value notation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ValueKind {
    /// `TRUE` / `FALSE`
    Boolean(bool),
    /// `NULL`
    Null,
    /// Signed integer literal (`SignedNumber`).
    Integer(IntLiteral),
    /// Real number literal (with optional leading `-`).
    Real(String),
    /// `PLUS-INFINITY`
    PlusInfinity,
    /// `MINUS-INFINITY`
    MinusInfinity,
    /// `NOT-A-NUMBER`
    NotANumber,
    /// `'...'B` bit string value.
    BitString(String),
    /// `'...'H` hexadecimal string value.
    HexString(String),
    /// `"..."` character string value.
    CharString(String),
    /// `DefinedValue`, `ParameterizedValue`, or `ValueFromObject` (`obj.&field`).
    Defined {
        /// Referenced value or object.
        target: DefinedRef,
        /// Optional actual parameters.
        params: Option<ActualParameterList>,
        /// Optional `.&field` extraction chain.
        field_path: Vec<String>,
    },
    /// `CHOICE` value (`identifier ":" Value`, X.680 §29.11).
    Choice {
        /// Chosen alternative identifier.
        alternative: String,
        /// Inner value.
        value: Box<Value>,
    },
    /// `OpenTypeFieldVal` (`Type ":" Value`, X.681 §14.6).
    OpenType {
        /// Concrete type.
        ty: Box<Type>,
        /// Value of that type.
        value: Box<Value>,
    },
    /// `CONTAINING Value` (X.680 §22.9, §23.3).
    Containing(Box<Value>),
    /// Braced `{ ... }` value (`SEQUENCE`, `SET`, `SEQUENCE OF`, `BIT STRING`, `OID`, etc.).
    Braced(BracedValue),
}

/// Structured or raw braced `{ ... }` value notation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BracedValue {
    /// Empty `{}`.
    Empty,
    /// Named component values `{ field1 val1, field2 val2 }`.
    NamedValues(Vec<(String, Value)>),
    /// Positional value list `{ val1, val2, ... }` (e.g. `SEQUENCE OF`, named bits, char tuples).
    ValueList(Vec<Value>),
    /// `OBJECT IDENTIFIER` value `{ itu-t(0) ... }`.
    Oid(Vec<OidComponent>),
    /// Fallback raw balanced token slice for ambiguous braced values.
    Raw(RawTokenSlice),
}
