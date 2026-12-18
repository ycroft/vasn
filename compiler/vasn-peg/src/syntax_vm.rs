//! Dynamic PEG virtual machine for ITU-T X.681 `CLASS ... WITH SYNTAX` specifications.
//!
//! Implements the compilation, static LL(1) anti-ambiguity checks, and runtime execution of
//! X.681 `WITH SYNTAX` clauses (`X.681 §7.9, §10.4–§10.12`).

use std::fmt;

use crate::cursor::TokenCursor;
use crate::error::PegResult;
use crate::span::SpannedToken;

/// The 32 ASN.1 reserved words forbidden as `Literal` words inside `WITH SYNTAX` (X.681 §10.6).
pub const FORBIDDEN_SYNTAX_WORDS: &[&str] = &[
    "ABSTRACT-SYNTAX",
    "BIT",
    "BOOLEAN",
    "CHARACTER",
    "CHOICE",
    "CONTAINING",
    "DATE",
    "DATE-TIME",
    "DURATION",
    "EMBEDDED",
    "END",
    "ENUMERATED",
    "EXTERNAL",
    "FALSE",
    "INSTANCE",
    "INTEGER",
    "MINUS-INFINITY",
    "NOT-A-NUMBER",
    "NULL",
    "OBJECT",
    "OCTET",
    "OID-IRI",
    "PLUS-INFINITY",
    "REAL",
    "RELATIVE-OID",
    "RELATIVE-OID-IRI",
    "SEQUENCE",
    "SET",
    "TIME",
    "TIME-OF-DAY",
    "TRUE",
    "TYPE-IDENTIFIER",
];

/// A validated literal token in an X.681 `WITH SYNTAX` clause (`Literal ::= word | ","`,
/// X.681 §10.5).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum SyntaxWord {
    /// An uppercase X.681 `word` (`A–Z` and `-` only, no digits, no trailing `-`, no `--`,
    /// and not one of the 32 reserved words forbidden by X.681 §10.6).
    Word(String),
    /// A comma `,` literal token.
    Comma,
}

impl SyntaxWord {
    /// Parses and validates a raw literal string per X.681 §7.9, §10.5, and §10.6.
    pub fn parse(raw: &str) -> Result<Self, SyntaxCompileError> {
        if raw == "," {
            return Ok(Self::Comma);
        }
        if !Self::is_valid_word(raw) {
            return Err(SyntaxCompileError::InvalidLiteral {
                literal: raw.to_owned(),
            });
        }
        if Self::is_forbidden_word(raw) {
            return Err(SyntaxCompileError::ForbiddenLiteral {
                literal: raw.to_owned(),
            });
        }
        Ok(Self::Word(raw.to_owned()))
    }

    /// Returns the string representation of this literal (`","` or the uppercase word).
    #[inline]
    pub fn as_str(&self) -> &str {
        match self {
            Self::Word(s) => s.as_str(),
            Self::Comma => ",",
        }
    }

    /// Returns `true` if `word` conforms to the X.681 §7.9 `word` lexical rule:
    /// non-empty, starts with `A–Z`, contains only `A–Z` and `-`, does not end with `-`,
    /// and contains no consecutive `--`.
    pub fn is_valid_word(word: &str) -> bool {
        let bytes = word.as_bytes();
        let Some(&first) = bytes.first() else {
            return false;
        };
        if !first.is_ascii_uppercase() {
            return false;
        }
        if bytes.last() == Some(&b'-') {
            return false;
        }
        let mut prev_hyphen = false;
        for &b in bytes {
            if b.is_ascii_uppercase() {
                prev_hyphen = false;
            } else if b == b'-' {
                if prev_hyphen {
                    return false;
                }
                prev_hyphen = true;
            } else {
                return false;
            }
        }
        true
    }

    /// Returns `true` if `word` is one of the 32 reserved words forbidden by X.681 §10.6.
    pub fn is_forbidden_word(word: &str) -> bool {
        FORBIDDEN_SYNTAX_WORDS.binary_search(&word).is_ok()
    }
}

/// Abstract syntax node for constructing an X.681 `WITH SYNTAX` grammar (`X.681 §10.5–§10.7`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyntaxNode {
    /// Exact literal keyword (`word`) or comma `","` (X.681 §10.5).
    Literal(String),
    /// Placeholder for a `CLASS` `PrimitiveFieldName` setting (`&field`), delegated to the
    /// caller's `parse_field` callback during execution.
    Field {
        /// Human-readable field name (e.g., `"&id"`, `"&Value"`).
        field_name: String,
        /// Stable numeric index identifying this field within the governing `CLASS`.
        field_idx: u16,
    },
    /// Ordered sequence of syntax nodes (flattened during compilation).
    Seq(Vec<SyntaxNode>),
    /// X.681 §10.7 `OptionalGroup` (`[ ... ]`), matched greedily per X.681 §10.10–§10.12.
    Optional(Vec<SyntaxNode>),
}

/// Static validation error returned by [`SyntaxProgram::compile`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyntaxCompileError {
    /// Top-level `WITH SYNTAX` list contains no tokens or groups.
    EmptySyntax,
    /// A `Literal` is neither `","` nor a valid X.681 §7.9 uppercase `word`.
    InvalidLiteral {
        /// The offending literal string.
        literal: String,
    },
    /// A `Literal` uses one of the 32 ASN.1 reserved words forbidden by X.681 §10.6.
    ForbiddenLiteral {
        /// The forbidden reserved word.
        literal: String,
    },
    /// A `PrimitiveFieldName` (`field_idx`) appears more than once (violates X.681 §10.9).
    DuplicateField {
        /// The duplicated field name.
        field_name: String,
        /// The duplicated field index.
        field_idx: u16,
    },
    /// An `Optional` group contains no nodes (violates X.681 §10.7).
    EmptyOptionalGroup,
    /// An `Optional` group contains no `Field` (violates X.681 §10.12(a)).
    OptionalGroupWithoutField,
    /// Two immediately adjacent optional groups, or an optional group and a following literal,
    /// share the same leading literal (violates X.681 §10.10 / §10.12(c)).
    AmbiguousOptionalFirstToken {
        /// The colliding leading literal word or comma.
        literal: String,
    },
    /// An `Optional` group starting with a `Literal` is immediately followed by a `Field` rather
    /// than a distinct `Literal` (violates X.681 §10.12(c)).
    OptionalFollowedByField {
        /// The name of the following field.
        field_name: String,
    },
    /// An `Optional` group that can start with a `Field` is immediately followed by another
    /// `Field` or field-starting `Optional` group (violates X.681 §10.12(b)).
    AmbiguousOptionalFieldStart,
}

impl fmt::Display for SyntaxCompileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptySyntax => write!(f, "WITH SYNTAX specification cannot be empty"),
            Self::InvalidLiteral { literal } => {
                write!(f, "invalid X.681 WITH SYNTAX literal '{literal}'")
            }
            Self::ForbiddenLiteral { literal } => {
                write!(
                    f,
                    "reserved word '{literal}' is forbidden in WITH SYNTAX (X.681 §10.6)"
                )
            }
            Self::DuplicateField {
                field_name,
                field_idx,
            } => write!(
                f,
                "duplicate field '{field_name}' (index {field_idx}) in WITH SYNTAX (X.681 §10.9)"
            ),
            Self::EmptyOptionalGroup => {
                write!(f, "empty optional group '[]' in WITH SYNTAX (X.681 §10.7)")
            }
            Self::OptionalGroupWithoutField => write!(
                f,
                "optional group must contain at least one field (X.681 §10.12(a))"
            ),
            Self::AmbiguousOptionalFirstToken { literal } => write!(
                f,
                "ambiguous leading literal '{literal}' after optional group (X.681 §10.10/§10.12(c))"
            ),
            Self::OptionalFollowedByField { field_name } => write!(
                f,
                "optional group starting with literal cannot be immediately followed by field '{field_name}' (X.681 §10.12(c))"
            ),
            Self::AmbiguousOptionalFieldStart => write!(
                f,
                "ambiguous field start following field-leading optional group (X.681 §10.12(b))"
            ),
        }
    }
}

impl std::error::Error for SyntaxCompileError {}

/// Precomputed FIRST-set summary for a compiled `Optional` group.
#[derive(Debug, Clone, Default)]
struct FirstSet {
    literals: Vec<String>,
    can_start_with_field: bool,
}

impl FirstSet {
    fn insert_literal(&mut self, lit: &str) {
        if !self.literals.iter().any(|existing| existing == lit) {
            self.literals.push(lit.to_owned());
        }
    }
}

/// Internal compiled instruction for [`SyntaxProgram`].
#[derive(Debug, Clone)]
enum CompiledNode {
    Literal(SyntaxWord),
    Field {
        field_name: String,
        field_idx: u16,
    },
    Optional {
        first: FirstSet,
        body: Vec<CompiledNode>,
    },
}

/// Compiled dynamic PEG matcher for a single X.681 `CLASS ... WITH SYNTAX` definition.
///
/// Built once per `CLASS` during Phase 2 lowering via [`SyntaxProgram::compile`], then executed
/// repeatedly against each `DefinedSyntax` object's token stream via [`SyntaxProgram::execute`].
#[derive(Debug, Clone)]
pub struct SyntaxProgram {
    nodes: Vec<CompiledNode>,
    field_indices: Vec<u16>,
}

impl SyntaxProgram {
    /// Compiles and statically validates a `WITH SYNTAX` node tree per X.681 §10.5–§10.12.
    ///
    /// Validation enforces:
    /// - Valid `word` / `,` literals and exclusion of all 32 forbidden reserved words (§10.6);
    /// - Unique field references (§10.9);
    /// - Non-empty optional groups containing at least one field (§10.12(a));
    /// - LL(1) anti-ambiguity checks on `Optional` leading tokens and following items
    ///   (§10.10, §10.12(b)–(c)).
    pub fn compile(nodes: Vec<SyntaxNode>) -> Result<Self, SyntaxCompileError> {
        let mut seen_fields = Vec::new();
        let compiled = compile_sequence(&nodes, &mut seen_fields)?;
        if compiled.is_empty() {
            return Err(SyntaxCompileError::EmptySyntax);
        }
        validate_sequence_ll1(&compiled)?;
        Ok(Self {
            nodes: compiled,
            field_indices: seen_fields,
        })
    }

    /// Returns the list of field indices referenced by this `WITH SYNTAX` program in syntax order.
    #[inline]
    pub fn field_indices(&self) -> &[u16] {
        &self.field_indices
    }

    /// Executes this `WITH SYNTAX` program against a bounded `cursor` (e.g., a Phase 2
    /// [`TokenCursor::sub_cursor`] over the interior of `{ ... }`), returning bound
    /// `(field_idx, V)` pairs and verifying that no trailing unconsumed tokens remain.
    ///
    /// - `match_literal(tok, literal)` tests whether token `tok` matches the expected literal
    ///   keyword or `","` (X.681 §10.6 Note: literal match takes precedence over references).
    /// - `parse_field(cursor, field_idx)` parses the `Setting` (`&Type`, `&value`, `&ObjectSet`,
    ///   etc.) for `field_idx` using `vasn-compiler`'s grammar rules.
    pub fn execute<'src, T, V, FL, FF>(
        &self,
        cursor: &mut TokenCursor<'src, T>,
        mut match_literal: FL,
        mut parse_field: FF,
    ) -> PegResult<Vec<(u16, V)>>
    where
        T: SpannedToken,
        FL: FnMut(&T, &str) -> bool,
        FF: FnMut(&mut TokenCursor<'src, T>, u16) -> PegResult<V>,
    {
        let bindings = self.execute_partial(cursor, &mut match_literal, &mut parse_field)?;
        if !cursor.is_eof() {
            return Err(cursor.fatal("unexpected trailing token in WITH SYNTAX object"));
        }
        Ok(bindings)
    }

    /// Like [`Self::execute`], but does not require `cursor.is_eof()` after matching — useful when
    /// embedding a `SyntaxProgram` inside a larger combinator such as [`crate::delimited`].
    pub fn execute_partial<'src, T, V, FL, FF>(
        &self,
        cursor: &mut TokenCursor<'src, T>,
        mut match_literal: FL,
        mut parse_field: FF,
    ) -> PegResult<Vec<(u16, V)>>
    where
        T: SpannedToken,
        FL: FnMut(&T, &str) -> bool,
        FF: FnMut(&mut TokenCursor<'src, T>, u16) -> PegResult<V>,
    {
        let mut out = Vec::with_capacity(self.field_indices.len());
        execute_nodes(
            &self.nodes,
            cursor,
            &mut match_literal,
            &mut parse_field,
            &mut out,
            false,
        )?;
        Ok(out)
    }
}

fn compile_sequence(
    nodes: &[SyntaxNode],
    seen_fields: &mut Vec<u16>,
) -> Result<Vec<CompiledNode>, SyntaxCompileError> {
    let mut out = Vec::with_capacity(nodes.len());
    for node in nodes {
        match node {
            SyntaxNode::Literal(raw) => {
                let word = SyntaxWord::parse(raw)?;
                out.push(CompiledNode::Literal(word));
            }
            SyntaxNode::Field {
                field_name,
                field_idx,
            } => {
                if seen_fields.contains(field_idx) {
                    return Err(SyntaxCompileError::DuplicateField {
                        field_name: field_name.clone(),
                        field_idx: *field_idx,
                    });
                }
                seen_fields.push(*field_idx);
                out.push(CompiledNode::Field {
                    field_name: field_name.clone(),
                    field_idx: *field_idx,
                });
            }
            SyntaxNode::Seq(inner) => {
                let flattened = compile_sequence(inner, seen_fields)?;
                out.extend(flattened);
            }
            SyntaxNode::Optional(inner) => {
                let body = compile_sequence(inner, seen_fields)?;
                if body.is_empty() {
                    return Err(SyntaxCompileError::EmptyOptionalGroup);
                }
                if !contains_field(&body) {
                    return Err(SyntaxCompileError::OptionalGroupWithoutField);
                }
                validate_sequence_ll1(&body)?;
                let first = compute_first_set(&body);
                out.push(CompiledNode::Optional { first, body });
            }
        }
    }
    Ok(out)
}

fn contains_field(nodes: &[CompiledNode]) -> bool {
    nodes.iter().any(|n| match n {
        CompiledNode::Field { .. } => true,
        CompiledNode::Optional { body, .. } => contains_field(body),
        CompiledNode::Literal(_) => false,
    })
}

fn compute_first_set(nodes: &[CompiledNode]) -> FirstSet {
    let mut first = FirstSet::default();
    for node in nodes {
        match node {
            CompiledNode::Literal(word) => {
                first.insert_literal(word.as_str());
                break;
            }
            CompiledNode::Field { .. } => {
                first.can_start_with_field = true;
                break;
            }
            CompiledNode::Optional {
                first: inner_first, ..
            } => {
                for lit in &inner_first.literals {
                    first.insert_literal(lit);
                }
                first.can_start_with_field |= inner_first.can_start_with_field;
            }
        }
    }
    first
}

fn validate_sequence_ll1(nodes: &[CompiledNode]) -> Result<(), SyntaxCompileError> {
    let mut pending_opt_literals: Vec<String> = Vec::new();
    let mut pending_opt_field_start = false;

    for node in nodes {
        match node {
            CompiledNode::Literal(word) => {
                let lit = word.as_str();
                if pending_opt_literals.iter().any(|prev| prev == lit) {
                    return Err(SyntaxCompileError::AmbiguousOptionalFirstToken {
                        literal: lit.to_owned(),
                    });
                }
                pending_opt_literals.clear();
                pending_opt_field_start = false;
            }
            CompiledNode::Field { field_name, .. } => {
                if !pending_opt_literals.is_empty() {
                    return Err(SyntaxCompileError::OptionalFollowedByField {
                        field_name: field_name.clone(),
                    });
                }
                if pending_opt_field_start {
                    return Err(SyntaxCompileError::AmbiguousOptionalFieldStart);
                }
            }
            CompiledNode::Optional { first, .. } => {
                for lit in &first.literals {
                    if pending_opt_literals.iter().any(|prev| prev == lit) {
                        return Err(SyntaxCompileError::AmbiguousOptionalFirstToken {
                            literal: lit.clone(),
                        });
                    }
                }
                if first.can_start_with_field && pending_opt_field_start {
                    return Err(SyntaxCompileError::AmbiguousOptionalFieldStart);
                }
                for lit in &first.literals {
                    if !pending_opt_literals.iter().any(|prev| prev == lit) {
                        pending_opt_literals.push(lit.clone());
                    }
                }
                pending_opt_field_start |= first.can_start_with_field;
            }
        }
    }

    Ok(())
}

fn execute_nodes<'src, T, V, FL, FF>(
    nodes: &[CompiledNode],
    cursor: &mut TokenCursor<'src, T>,
    match_literal: &mut FL,
    parse_field: &mut FF,
    out: &mut Vec<(u16, V)>,
    mut committed: bool,
) -> PegResult<()>
where
    T: SpannedToken,
    FL: FnMut(&T, &str) -> bool,
    FF: FnMut(&mut TokenCursor<'src, T>, u16) -> PegResult<V>,
{
    for node in nodes {
        match node {
            CompiledNode::Literal(word) => {
                let expected = word.as_str();
                if cursor.peek().is_some_and(|tok| match_literal(tok, expected)) {
                    cursor.advance();
                    committed = true;
                } else {
                    let msg = format!("expected literal '{expected}'");
                    return if committed {
                        Err(cursor.fatal(msg))
                    } else {
                        Err(cursor.expected_message(msg))
                    };
                }
            }
            CompiledNode::Field {
                field_name,
                field_idx,
            } => {
                let before = cursor.pos();
                match parse_field(cursor, *field_idx) {
                    Ok(val) => {
                        if cursor.pos() > before {
                            committed = true;
                        }
                        out.push((*field_idx, val));
                    }
                    Err(mut err) => {
                        if committed && !err.is_fatal {
                            if err.message.is_none() {
                                err = err.with_message(format!(
                                    "expected setting for field '{field_name}'"
                                ));
                            }
                            err = err.into_fatal();
                        }
                        cursor.record_furthest(&err);
                        return Err(err);
                    }
                }
            }
            CompiledNode::Optional { first, body } => {
                // X.681 §10.10 LL(1) leading-token fast path.
                let matches_leading_literal = cursor
                    .peek()
                    .is_some_and(|tok| first.literals.iter().any(|lit| match_literal(tok, lit)));
                if !matches_leading_literal && !first.can_start_with_field {
                    continue;
                }

                let cp = cursor.checkpoint();
                let out_len = out.len();

                // Enter optional group uncommitted; once its leading literal or field consumes
                // tokens, `execute_nodes` flips `committed = true` so subsequent mismatches inside
                // the group become fatal rather than silently backtracking.
                match execute_nodes(body, cursor, match_literal, parse_field, out, false) {
                    Ok(()) => {
                        if cursor.pos() == cp.pos() {
                            // Reject zero-progress optional group match.
                            out.truncate(out_len);
                            cursor.rollback(cp);
                        } else if out.len() == out_len {
                            // X.681 §10.12(d): literals inside an OptionalGroup cannot appear
                            // without at least one populated field setting inside that group.
                            return Err(cursor.fatal(
                                "optional WITH SYNTAX group matched literal without any field setting (X.681 §10.12(d))",
                            ));
                        } else {
                            committed = true;
                        }
                    }
                    Err(err) if err.is_fatal => {
                        cursor.record_furthest(&err);
                        return Err(err);
                    }
                    Err(err) => {
                        cursor.record_furthest(&err);
                        out.truncate(out_len);
                        cursor.rollback(cp);
                    }
                }
            }
        }
    }

    Ok(())
}
