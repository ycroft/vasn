//! Structured semantic analysis and IR-lowering error types for `vasn-compiler`.

use std::fmt;

use vasn_ir::IrValidationError;

use crate::parser::ParseError;

/// Error returned during ASN.1 compilation (I/O, parsing, semantic analysis, or IR validation).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SemaError {
    /// Failed to read an ASN.1 source file from disk.
    Io {
        /// File path that could not be read.
        path: String,
        /// Operating-system error message.
        message: String,
    },
    /// Lexical or syntactic error from Phase 1 parsing.
    Parse(ParseError),
    /// Two input modules declared the exact same module name.
    DuplicateModule {
        /// Duplicated module name.
        module: String,
    },
    /// Two assignments in the same module share the same symbol name.
    DuplicateSymbol {
        /// Defining module name.
        module: String,
        /// Duplicated symbol name.
        symbol: String,
    },
    /// An `IMPORTS` clause could not be resolved (missing module, missing symbol, or not exported).
    UnresolvedImport {
        /// Module containing the `IMPORTS` clause.
        importing_module: String,
        /// Source module named in `FROM <module>`.
        from_module: String,
        /// Symbol requested from `from_module`.
        symbol: String,
        /// Human-readable reason for failure.
        reason: String,
    },
    /// A type, value, class, object, or object-set reference could not be resolved.
    UnresolvedSymbol {
        /// Module where the reference appears.
        module: String,
        /// Unresolved symbol spelling.
        symbol: String,
        /// Contextual description (e.g., assignment or field name).
        context: String,
    },
    /// Circular or non-terminating X.683 parameterized instantiation (X.683 §8.6–§8.8).
    CircularParameterization {
        /// Parameterized template involved in the cycle.
        template: String,
        /// Ordered instantiation chain leading to the cycle.
        chain: Vec<String>,
    },
    /// Actual parameter count does not match formal `ParameterList` arity (X.683 §9.6).
    ArityMismatch {
        /// Parameterized template name.
        template: String,
        /// Number of formal parameters.
        expected: usize,
        /// Number of actual arguments provided.
        actual: usize,
    },
    /// `ENUMERATED` extension additions are not strictly ascending (X.680 §20.5).
    NonAscendingEnumExtension {
        /// Defining module name.
        module: String,
        /// Defining type name.
        type_name: String,
        /// Offending extension item identifier.
        item: String,
        /// Integer value of the offending extension item.
        value: i128,
        /// Integer value of the immediately preceding extension item.
        previous: i128,
    },
    /// Duplicate integer value inside an `ENUMERATED` type (X.680 §20.6).
    DuplicateEnumValue {
        /// Defining module name.
        module: String,
        /// Defining type name.
        type_name: String,
        /// Offending enumeration item identifier.
        item: String,
        /// Duplicated integer value.
        value: i128,
    },
    /// Duplicate item identifier inside an `ENUMERATED` type (X.680 §20.1–§20.2).
    DuplicateEnumIdentifier {
        /// Defining module name.
        module: String,
        /// Defining type name.
        type_name: String,
        /// Duplicated enumeration item identifier.
        item: String,
    },
    /// Invalid X.681 `CLASS ... WITH SYNTAX` specification (X.681 §10).
    InvalidWithSyntax {
        /// Defining module name.
        module: String,
        /// Governing class name.
        class_name: String,
        /// Diagnostic details.
        message: String,
    },
    /// Failed to parse an Information Object body via `WITH SYNTAX` or `DefaultSyntax` (X.681 §11).
    ObjectSyntaxError {
        /// Module where the object appears.
        module: String,
        /// Governing class name.
        class_name: String,
        /// Object or object-set context name.
        context: String,
        /// Diagnostic details.
        message: String,
    },
    /// Two objects in an Object Set define conflicting target types for the same `UNIQUE` key (X.681 §9.7).
    DuplicateUniqueKey {
        /// Object set name.
        object_set: String,
        /// Colliding integer `UNIQUE` key value.
        key: i64,
    },
    /// Invalid X.682 `ComponentRelationConstraint` (`@` / `@.` scoping or type mismatch).
    InvalidComponentRelation {
        /// Module where the constraint appears.
        module: String,
        /// Enclosing type name.
        type_name: String,
        /// Offending `@` notation spelling.
        at: String,
        /// Diagnostic details.
        message: String,
    },
    /// Invalid or malformed subtype/size/contents constraint.
    InvalidConstraint {
        /// Module where the constraint appears.
        module: String,
        /// Type or field context.
        context: String,
        /// Diagnostic details.
        message: String,
    },
    /// Failed to evaluate an integer or symbolic constant expression.
    ConstantEvalError {
        /// Module where the constant expression appears.
        module: String,
        /// Constant or type context.
        context: String,
        /// Diagnostic details.
        message: String,
    },
    /// Invalid `COMPONENTS OF` expansion (non-`SEQUENCE`/`SET` target or cycle, X.680 §25.5).
    InvalidComponentsOf {
        /// Defining module name.
        module: String,
        /// Enclosing type name.
        type_name: String,
        /// Diagnostic details.
        message: String,
    },
    /// Post-lowering `vasn_ir::IrValidator::validate` check failed.
    IrValidation(IrValidationError),
    /// Compiler table or recursion limit exceeded.
    InternalLimitExceeded {
        /// Diagnostic details.
        message: String,
    },
}

impl From<ParseError> for SemaError {
    fn from(err: ParseError) -> Self {
        Self::Parse(err)
    }
}

impl From<IrValidationError> for SemaError {
    fn from(err: IrValidationError) -> Self {
        Self::IrValidation(err)
    }
}

impl fmt::Display for SemaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, message } => write!(f, "I/O error reading '{path}': {message}"),
            Self::Parse(err) => write!(f, "{err}"),
            Self::DuplicateModule { module } => write!(f, "duplicate module definition '{module}'"),
            Self::DuplicateSymbol { module, symbol } => {
                write!(f, "duplicate symbol '{symbol}' in module '{module}'")
            }
            Self::UnresolvedImport {
                importing_module,
                from_module,
                symbol,
                reason,
            } => write!(
                f,
                "unresolved import '{symbol}' from '{from_module}' in module '{importing_module}': {reason}"
            ),
            Self::UnresolvedSymbol {
                module,
                symbol,
                context,
            } => write!(
                f,
                "unresolved symbol '{symbol}' in module '{module}' ({context})"
            ),
            Self::CircularParameterization { template, chain } => write!(
                f,
                "circular or non-terminating parameterization involving '{template}' (X.683 §8.6-§8.8): {}",
                chain.join(" -> ")
            ),
            Self::ArityMismatch {
                template,
                expected,
                actual,
            } => write!(
                f,
                "parameter arity mismatch for '{template}': expected {expected}, found {actual}"
            ),
            Self::NonAscendingEnumExtension {
                module,
                type_name,
                item,
                value,
                previous,
            } => write!(
                f,
                "ENUMERATED '{module}.{type_name}' extension item '{item}' has value {value} <= previous {previous} (violates X.680 §20.5)"
            ),
            Self::DuplicateEnumValue {
                module,
                type_name,
                item,
                value,
            } => write!(
                f,
                "ENUMERATED '{module}.{type_name}' item '{item}' reuses value {value} (violates X.680 §20.6)"
            ),
            Self::DuplicateEnumIdentifier {
                module,
                type_name,
                item,
            } => write!(
                f,
                "ENUMERATED '{module}.{type_name}' defines duplicate identifier '{item}' (violates X.680 §20.1-§20.2)"
            ),
            Self::InvalidWithSyntax {
                module,
                class_name,
                message,
            } => write!(
                f,
                "invalid WITH SYNTAX on CLASS '{module}.{class_name}': {message}"
            ),
            Self::ObjectSyntaxError {
                module,
                class_name,
                context,
                message,
            } => write!(
                f,
                "object syntax error for CLASS '{class_name}' in '{module}.{context}': {message}"
            ),
            Self::DuplicateUniqueKey { object_set, key } => write!(
                f,
                "duplicate UNIQUE key {key} in object set '{object_set}' (violates X.681 §9.7)"
            ),
            Self::InvalidComponentRelation {
                module,
                type_name,
                at,
                message,
            } => write!(
                f,
                "invalid component relation '{at}' in '{module}.{type_name}': {message}"
            ),
            Self::InvalidConstraint {
                module,
                context,
                message,
            } => write!(f, "invalid constraint in '{module}.{context}': {message}"),
            Self::ConstantEvalError {
                module,
                context,
                message,
            } => write!(
                f,
                "failed to evaluate constant in '{module}.{context}': {message}"
            ),
            Self::InvalidComponentsOf {
                module,
                type_name,
                message,
            } => write!(
                f,
                "invalid COMPONENTS OF in '{module}.{type_name}': {message}"
            ),
            Self::IrValidation(err) => write!(f, "IR validation failed: {err}"),
            Self::InternalLimitExceeded { message } => {
                write!(f, "compiler limit exceeded: {message}")
            }
        }
    }
}

impl std::error::Error for SemaError {}
