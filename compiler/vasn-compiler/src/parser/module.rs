//! ITU-T X.680 (§13–§16), X.681 (§9, §11, §12) & X.683 (§8) module and assignment parsers.

use vasn_peg::{ByteSpan, PegResult, TokenCursor, cut, many0, separated1};

use crate::ast::{
    AssignedIdentifier, Assignment, DefinitiveId, Exports, ImportFromModule, ModuleDef,
    ObjectClassAssignment, SelectionOption, SetAssignment, SetAssignmentBody, SymbolRef,
    TagDefault, Type, TypeAssignment, TypeKind, ValueOrObjectAssignment, ValueOrRawObject,
};
use crate::lexer::{Keyword, Token, TokenKind};
use crate::parser::{
    Cursor, capture_balanced_braces, constraints, eat_any_ident, eat_assign, eat_comma, eat_kw,
    eat_lbrace, eat_rbrace, eat_semicolon, eat_upper_ident, ioc, params, parse_defined_lower_ref,
    peek_kind, peek_kw, types, values,
};

/// Parses a complete `ModuleDefinition` (X.680 §13.1):
/// ```text
/// ModuleIdentifier DEFINITIONS
///   [EncodingReferenceDefault] [TagDefault] [ExtensionDefault]
/// "::=" BEGIN [Exports] [Imports] [AssignmentList] [EncodingControlSections] END
/// ```
pub fn parse_module_def(c: &mut Cursor<'_>) -> PegResult<ModuleDef> {
    let start_pos = c.pos();

    // ModuleIdentifier ::= modulereference [DefinitiveIdentification]
    let (name, _) = eat_upper_ident(c)?;
    let definitive_id = if peek_kind(c, &TokenKind::LBrace) {
        let id_start = c.pos();
        let (oid, _) = values::parse_braced_oid(c)?;
        let iri = match c.peek() {
            Some(Token {
                kind: TokenKind::CString(s),
                ..
            }) => {
                let s = s.clone();
                c.advance();
                Some(s)
            }
            _ => None,
        };
        Some(DefinitiveId {
            oid,
            iri,
            span: c.span_since(id_start),
        })
    } else {
        None
    };

    cut(eat_kw(c, Keyword::Definitions))?;

    // Optional EncodingReferenceDefault: `encodingreference INSTRUCTIONS`
    let encoding_reference_default = if matches!(
        (c.peek(), c.peek_n(1)),
        (
            Some(tok),
            Some(Token {
                kind: TokenKind::Keyword(Keyword::Instructions),
                ..
            }),
        ) if tok.is_all_caps_ident()
    ) {
        let (enc, _) = eat_upper_ident(c)?;
        eat_kw(c, Keyword::Instructions)?;
        Some(enc)
    } else {
        None
    };

    // Optional TagDefault: `(EXPLICIT | IMPLICIT | AUTOMATIC) TAGS`
    let tag_default = if peek_kw(c, Keyword::Explicit) {
        eat_kw(c, Keyword::Explicit)?;
        cut(eat_kw(c, Keyword::Tags))?;
        TagDefault::Explicit
    } else if peek_kw(c, Keyword::Implicit) {
        eat_kw(c, Keyword::Implicit)?;
        cut(eat_kw(c, Keyword::Tags))?;
        TagDefault::Implicit
    } else if peek_kw(c, Keyword::Automatic) {
        eat_kw(c, Keyword::Automatic)?;
        cut(eat_kw(c, Keyword::Tags))?;
        TagDefault::Automatic
    } else {
        TagDefault::Explicit
    };

    // Optional ExtensionDefault: `EXTENSIBILITY IMPLIED`
    let extensibility_implied = if peek_kw(c, Keyword::Extensibility) {
        eat_kw(c, Keyword::Extensibility)?;
        cut(eat_kw(c, Keyword::Implied))?;
        true
    } else {
        false
    };

    cut(eat_assign(c))?;
    cut(eat_kw(c, Keyword::Begin))?;

    // Optional Exports (X.680 §13.13–§13.14)
    let exports = if peek_kw(c, Keyword::Exports) {
        parse_exports(c)?
    } else {
        Exports::All
    };

    // Optional Imports (X.680 §13.16)
    let imports = if peek_kw(c, Keyword::Imports) {
        parse_imports(c)?
    } else {
        Vec::new()
    };

    // AssignmentList (0 or more assignments until END or ENCODING-CONTROL)
    let mut assignments = Vec::new();
    while !c.is_eof()
        && !peek_kw(c, Keyword::End)
        && !peek_kw(c, Keyword::EncodingControl)
    {
        assignments.push(parse_assignment(c)?);
    }

    // Optional EncodingControlSections (skip until END)
    while peek_kw(c, Keyword::EncodingControl) {
        c.advance();
        while !c.is_eof()
            && !peek_kw(c, Keyword::End)
            && !peek_kw(c, Keyword::EncodingControl)
        {
            c.advance();
        }
    }

    cut(eat_kw(c, Keyword::End))?;

    Ok(ModuleDef {
        name,
        definitive_id,
        encoding_reference_default,
        tag_default,
        extensibility_implied,
        exports,
        imports,
        assignments,
        span: c.span_since(start_pos),
    })
}

fn parse_exports(c: &mut Cursor<'_>) -> PegResult<Exports> {
    eat_kw(c, Keyword::Exports)?;
    if peek_kw(c, Keyword::All) {
        eat_kw(c, Keyword::All)?;
        cut(eat_semicolon(c))?;
        return Ok(Exports::All);
    }
    if peek_kind(c, &TokenKind::Semicolon) {
        eat_semicolon(c)?;
        return Ok(Exports::Symbols(Vec::new()));
    }
    let syms = cut(separated1(c, parse_symbol_ref, eat_comma))?;
    cut(eat_semicolon(c))?;
    Ok(Exports::Symbols(syms))
}

fn parse_imports(c: &mut Cursor<'_>) -> PegResult<Vec<ImportFromModule>> {
    eat_kw(c, Keyword::Imports)?;
    if peek_kind(c, &TokenKind::Semicolon) {
        eat_semicolon(c)?;
        return Ok(Vec::new());
    }
    let groups = cut(many0(c, parse_import_group))?;
    cut(eat_semicolon(c))?;
    Ok(groups)
}

fn parse_import_group(c: &mut Cursor<'_>) -> PegResult<ImportFromModule> {
    if peek_kind(c, &TokenKind::Semicolon) {
        return Err(c.expect_label("imported symbol"));
    }
    let start_pos = c.pos();
    let symbols = separated1(c, parse_symbol_ref, eat_comma)?;
    cut(eat_kw(c, Keyword::From))?;
    let (module, _) = cut(eat_upper_ident(c))?;

    // Optional AssignedIdentifier (`ObjectIdentifierValue | DefinedValue`)
    let assigned_id = if peek_kind(c, &TokenKind::LBrace) {
        let (oid, span) = cut(values::parse_braced_oid(c))?;
        Some(AssignedIdentifier::Oid(oid, span))
    } else if matches!(
        (c.peek(), c.peek_n(1), c.peek_n(2)),
        (
            Some(Token {
                kind: TokenKind::UpperIdent(_),
                ..
            }),
            Some(Token {
                kind: TokenKind::Dot,
                ..
            }),
            Some(Token {
                kind: TokenKind::LowerIdent(_),
                ..
            }),
        )
    ) || (matches!(
        c.peek(),
        Some(Token {
            kind: TokenKind::LowerIdent(_),
            ..
        })
    ) && !matches!(
        c.peek_n(1),
        Some(Token {
            kind: TokenKind::Comma | TokenKind::Keyword(Keyword::From) | TokenKind::LBrace,
            ..
        })
    )) {
        Some(AssignedIdentifier::DefinedValue(parse_defined_lower_ref(c)?))
    } else {
        None
    };

    // Optional SelectionOption: `WITH "SUCCESSORS" | WITH "DESCENDANTS"` (X.680 §13.1)
    let selection = if peek_kw(c, Keyword::With) {
        eat_kw(c, Keyword::With)?;
        let (word, _) = cut(eat_upper_ident(c))?;
        match word.as_str() {
            "SUCCESSORS" => Some(SelectionOption::WithSuccessors),
            "DESCENDANTS" => Some(SelectionOption::WithDescendants),
            _ => {
                return Err(c.fatal(format!(
                    "expected `SUCCESSORS` or `DESCENDANTS` after `WITH`, found `{word}`"
                )));
            }
        }
    } else {
        None
    };

    Ok(ImportFromModule {
        symbols,
        module,
        assigned_id,
        selection,
        span: c.span_since(start_pos),
    })
}

/// Parses `Symbol ::= Reference [ "{" "}" ]` (X.680 §13.13, X.683 §9.1).
fn parse_symbol_ref(c: &mut Cursor<'_>) -> PegResult<SymbolRef> {
    let start_pos = c.pos();
    let (name, _) = eat_any_ident(c)?;
    let is_parameterized = if peek_kind(c, &TokenKind::LBrace) {
        eat_lbrace(c)?;
        cut(eat_rbrace(c))?;
        true
    } else {
        false
    };
    Ok(SymbolRef {
        name,
        is_parameterized,
        span: c.span_since(start_pos),
    })
}

/// Parses any of the 12 X.680/X.681/X.683 top-level assignments (6 normal + 6 parameterized).
fn parse_assignment(c: &mut Cursor<'_>) -> PegResult<Assignment> {
    let start_pos = c.pos();
    let Some(first) = c.peek() else {
        return Err(c.expect_label("assignment"));
    };

    match &first.kind {
        // Starts with UpperIdent:
        //   - TypeAssignment:             Name [ParamList] ::= Type
        //   - ObjectClassAssignment:      NAME [ParamList] ::= CLASS { ... } [WITH SYNTAX ...]
        //   - ValueSetTypeAssignment:     Name [ParamList] Type ::= { ElementSetSpecs }
        //   - ObjectSetAssignment:        Name [ParamList] CLASS ::= { ObjectSetSpec }
        TokenKind::UpperIdent(_) => {
            let (name, _) = eat_upper_ident(c)?;
            let param_list = if peek_kind(c, &TokenKind::LBrace) {
                Some(cut(params::parse_parameter_list(c))?)
            } else {
                None
            };

            // Direct `::=` -> ObjectClassAssignment or TypeAssignment
            if peek_kind(c, &TokenKind::Assign) {
                eat_assign(c)?;
                if peek_kw(c, Keyword::Class) {
                    let class = cut(ioc::parse_object_class(c))?;
                    return Ok(Assignment::ObjectClass(ObjectClassAssignment {
                        name,
                        params: param_list,
                        class,
                        span: c.span_since(start_pos),
                    }));
                }
                let ty = cut(types::parse_type(c))?;
                return Ok(Assignment::Type(TypeAssignment {
                    name,
                    params: param_list,
                    ty,
                    span: c.span_since(start_pos),
                }));
            }

            // Governor followed by `::=` -> ObjectSetAssignment or ValueSetTypeAssignment
            let governor = cut(types::parse_type(c))?;
            cut(eat_assign(c))?;
            let body = cut(parse_set_assignment_body(c, &governor))?;
            Ok(Assignment::ValueSetOrObjectSet(SetAssignment {
                name,
                params: param_list,
                governor,
                body,
                span: c.span_since(start_pos),
            }))
        }

        // Starts with LowerIdent:
        //   - ValueAssignment:  name [ParamList] Type ::= Value
        //   - ObjectAssignment: name [ParamList] CLASS ::= Object ({ WITH SYNTAX ... } | ref)
        TokenKind::LowerIdent(_) => {
            let (name, _) = eat_any_ident(c)?;
            let param_list = if peek_kind(c, &TokenKind::LBrace) {
                Some(cut(params::parse_parameter_list(c))?)
            } else {
                None
            };
            let governor = cut(types::parse_type(c))?;
            cut(eat_assign(c))?;

            let value = if peek_kind(c, &TokenKind::LBrace) && may_be_class_governor(&governor) {
                // Phase 1 balanced token capture for X.681 CLASS object definitions
                // (e.g. `miniSetup MINI-PROCEDURE ::= { INITIATING MESSAGE ... }`).
                let raw = cut(capture_balanced_braces(c))?;
                ValueOrRawObject::RawBraced(raw)
            } else {
                let val = cut(values::parse_value(c))?;
                ValueOrRawObject::Value(val)
            };

            Ok(Assignment::ValueOrObject(ValueOrObjectAssignment {
                name,
                params: param_list,
                governor,
                value,
                span: c.span_since(start_pos),
            }))
        }

        _ => Err(c.fatal("expected assignment identifier or `END`")),
    }
}

/// Returns `true` if `governor` could syntactically name an X.681 Information Object Class
/// (an ALL-CAPS `DefinedRef` with no subtype constraints, or built-in `TYPE-IDENTIFIER` /
/// `ABSTRACT-SYNTAX`).
fn may_be_class_governor(governor: &Type) -> bool {
    if !governor.constraints.is_empty() {
        return false;
    }
    match &governor.kind {
        TypeKind::Defined { target, .. } => {
            !target.name.bytes().any(|b| b.is_ascii_lowercase())
        }
        _ => false,
    }
}

/// Parses `{ ... }` on the RHS of a `ValueSetTypeAssignment` or `ObjectSetAssignment`.
fn parse_set_assignment_body(
    c: &mut Cursor<'_>,
    governor: &Type,
) -> PegResult<SetAssignmentBody> {
    let raw = capture_balanced_braces(c)?;
    let sub_eof = ByteSpan::empty(raw.span.end);

    if may_be_class_governor(governor) {
        // Try ObjectSetSpec first (covers all S1AP/X.681 object sets including `{ ... }`).
        let mut sub = TokenCursor::new(&raw.tokens, sub_eof);
        match ioc::parse_object_set_spec(&mut sub) {
            Ok(spec) if sub.is_eof() => {
                return Ok(SetAssignmentBody::ObjectSet { spec, raw });
            }
            _ => {}
        }
        // Fallback: might be a ValueSetTypeAssignment governed by an ALL-CAPS Type alias.
        let mut sub_vs = TokenCursor::new(&raw.tokens, sub_eof);
        match constraints::parse_element_set_specs(&mut sub_vs) {
            Ok(spec) if sub_vs.is_eof() => {
                return Ok(SetAssignmentBody::ValueSet { spec, raw });
            }
            Err(_) => {
                // Report the object-set error for clearer IOC diagnostics.
                let mut sub_err = TokenCursor::new(&raw.tokens, sub_eof);
                let obj_err = ioc::parse_object_set_spec(&mut sub_err)
                    .err()
                    .unwrap_or_else(|| sub_err.fatal("invalid object set or value set body"));
                let best = sub_err.into_best_error(obj_err).into_fatal();
                return Err(super::offset_sub_error(best, &raw));
            }
            Ok(_) => {
                let err = sub_vs.fatal("unexpected trailing token inside set assignment `{ ... }`");
                return Err(super::offset_sub_error(err, &raw));
            }
        }
    }

    // Unambiguously a ValueSetTypeAssignment (governor is a built-in/mixed-case/constrained Type).
    let mut sub = TokenCursor::new(&raw.tokens, sub_eof);
    match constraints::parse_element_set_specs(&mut sub) {
        Ok(spec) if sub.is_eof() => Ok(SetAssignmentBody::ValueSet { spec, raw }),
        Ok(_) => {
            let err = sub.fatal("unexpected trailing token inside value set `{ ... }`");
            Err(super::offset_sub_error(err, &raw))
        }
        Err(err) => {
            let best = sub.into_best_error(err).into_fatal();
            Err(super::offset_sub_error(best, &raw))
        }
    }
}
