//! ITU-T X.681 Information Object Class (`CLASS`, `WITH SYNTAX`) & Object Set parsers.

use vasn_peg::{
    ByteSpan, PegResult, TokenCursor, cut, delimited, many1, opt, separated1,
};

use crate::ast::{
    FieldSpec, FieldSpecKind, ObjectClass, ObjectClassDefn, ObjectSet, ObjectSetElement,
    ObjectSetExpr, ObjectSetSpec, SyntaxTokenOrGroup, ValueOrRawObject,
};
use crate::lexer::{Keyword, Token, TokenKind};
use crate::parser::{
    Cursor, capture_balanced_braces, eat_amp_ident, eat_comma, eat_kw, eat_lbrace, eat_lbracket,
    eat_lparen, eat_rbrace, eat_rbracket, eat_rparen, params, parse_defined_any_ref,
    parse_defined_upper_ref, parse_dot_field_path, peek_kind, peek_kw, types, values,
};

/// Parses an X.681 `ObjectClass` (`CLASS { ... } [WITH SYNTAX { ... }]` or `DefinedObjectClass`).
pub fn parse_object_class(c: &mut Cursor<'_>) -> PegResult<ObjectClass> {
    if peek_kw(c, Keyword::Class) {
        return Ok(ObjectClass::Defn(parse_object_class_defn(c)?));
    }
    let start_pos = c.pos();
    let target = parse_defined_upper_ref(c)?;
    let actual_params = if peek_kind(c, &TokenKind::LBrace) {
        opt(c, params::parse_actual_parameter_list)?
    } else {
        None
    };
    Ok(ObjectClass::Defined {
        target,
        params: actual_params,
        span: c.span_since(start_pos),
    })
}

/// Parses `CLASS "{" FieldSpec "," + "}" [WITH SYNTAX SyntaxList]` (X.681 §9.3).
pub fn parse_object_class_defn(c: &mut Cursor<'_>) -> PegResult<ObjectClassDefn> {
    let start_pos = c.pos();
    eat_kw(c, Keyword::Class)?;
    let fields = cut(delimited(
        c,
        eat_lbrace,
        |c2| separated1(c2, parse_field_spec, eat_comma),
        eat_rbrace,
    ))?;
    let with_syntax = if peek_kw(c, Keyword::With) {
        Some(parse_with_syntax_spec(c)?)
    } else {
        None
    };
    Ok(ObjectClassDefn {
        fields,
        with_syntax,
        span: c.span_since(start_pos),
    })
}

/// Parses one `FieldSpec` inside `CLASS { ... }` (X.681 §9.4–§9.12).
fn parse_field_spec(c: &mut Cursor<'_>) -> PegResult<FieldSpec> {
    let start_pos = c.pos();
    let (name, is_upper, _) = eat_amp_ident(c)?;

    if is_upper {
        // Case 1: TypeFieldSpec `&TypeField [OPTIONAL | DEFAULT Type]` (X.681 §9.5)
        if peek_kind(c, &TokenKind::Comma) || peek_kind(c, &TokenKind::RBrace) {
            return Ok(FieldSpec {
                name,
                is_upper,
                kind: FieldSpecKind::TypeField {
                    optional: false,
                    default: None,
                },
                span: c.span_since(start_pos),
            });
        }
        if peek_kw(c, Keyword::Optional) {
            eat_kw(c, Keyword::Optional)?;
            return Ok(FieldSpec {
                name,
                is_upper,
                kind: FieldSpecKind::TypeField {
                    optional: true,
                    default: None,
                },
                span: c.span_since(start_pos),
            });
        }
        if peek_kw(c, Keyword::Default) {
            eat_kw(c, Keyword::Default)?;
            let ty = cut(types::parse_type(c))?;
            return Ok(FieldSpec {
                name,
                is_upper,
                kind: FieldSpecKind::TypeField {
                    optional: false,
                    default: Some(ty),
                },
                span: c.span_since(start_pos),
            });
        }

        // Case 2: VariableTypeValueSetFieldSpec `&VS FieldName [OPTIONAL | DEFAULT ValueSet]`
        if matches!(
            c.peek(),
            Some(Token {
                kind: TokenKind::AmpUpperIdent(_) | TokenKind::AmpLowerIdent(_),
                ..
            })
        ) {
            let field_path = parse_field_name(c)?;
            let (optional, default) = parse_optional_or_default_val_or_raw(c)?;
            return Ok(FieldSpec {
                name,
                is_upper,
                kind: FieldSpecKind::VariableField {
                    field_path,
                    optional,
                    default,
                },
                span: c.span_since(start_pos),
            });
        }

        // Case 3: FixedTypeValueSetFieldSpec or ObjectSetFieldSpec (`&F Governor ...`)
        let governor = cut(types::parse_type(c))?;
        let (optional, default) = parse_optional_or_default_val_or_raw(c)?;
        return Ok(FieldSpec {
            name,
            is_upper,
            kind: FieldSpecKind::GovernedField {
                governor,
                unique: false,
                optional,
                default,
            },
            span: c.span_since(start_pos),
        });
    }

    // Lowercase `&field`:
    // Case 1: VariableTypeValueFieldSpec `&val FieldName [OPTIONAL | DEFAULT Value]`
    if matches!(
        c.peek(),
        Some(Token {
            kind: TokenKind::AmpUpperIdent(_) | TokenKind::AmpLowerIdent(_),
            ..
        })
    ) {
        let field_path = parse_field_name(c)?;
        let (optional, default) = parse_optional_or_default_val_or_raw(c)?;
        return Ok(FieldSpec {
            name,
            is_upper,
            kind: FieldSpecKind::VariableField {
                field_path,
                optional,
                default,
            },
            span: c.span_since(start_pos),
        });
    }

    // Case 2: FixedTypeValueFieldSpec or ObjectFieldSpec (`&f Governor [UNIQUE] [OPTIONAL | DEFAULT ...]`)
    let governor = cut(types::parse_type(c))?;
    let unique = if peek_kw(c, Keyword::Unique) {
        eat_kw(c, Keyword::Unique)?;
        true
    } else {
        false
    };
    let (optional, default) = parse_optional_or_default_val_or_raw(c)?;
    Ok(FieldSpec {
        name,
        is_upper,
        kind: FieldSpecKind::GovernedField {
            governor,
            unique,
            optional,
            default,
        },
        span: c.span_since(start_pos),
    })
}

/// Parses `FieldName ::= PrimitiveFieldName "." +` (X.681 §9.4).
fn parse_field_name(c: &mut Cursor<'_>) -> PegResult<Vec<String>> {
    let (first, _, _) = eat_amp_ident(c)?;
    let mut path = vec![first];
    if let Some(rest) = opt(c, parse_dot_field_path)? {
        path.extend(rest);
    }
    Ok(path)
}

fn parse_optional_or_default_val_or_raw(
    c: &mut Cursor<'_>,
) -> PegResult<(bool, Option<ValueOrRawObject>)> {
    if peek_kw(c, Keyword::Optional) {
        eat_kw(c, Keyword::Optional)?;
        return Ok((true, None));
    }
    if peek_kw(c, Keyword::Default) {
        eat_kw(c, Keyword::Default)?;
        if peek_kind(c, &TokenKind::LBrace) {
            let raw = cut(capture_balanced_braces(c))?;
            return Ok((false, Some(ValueOrRawObject::RawBraced(raw))));
        }
        let val = cut(values::parse_value(c))?;
        return Ok((false, Some(ValueOrRawObject::Value(val))));
    }
    Ok((false, None))
}

/// Parses `WITH SYNTAX "{" TokenOrGroupSpec+ "}"` (X.681 §10.5).
///
/// Because the lexer emits individual `[` and `]` tokens, nested optional groups like `[[ ... ]]`
/// parse directly as nested [`SyntaxTokenOrGroup::OptionalGroup`] nodes per X.681 §10.5 Note 2.
fn parse_with_syntax_spec(c: &mut Cursor<'_>) -> PegResult<Vec<SyntaxTokenOrGroup>> {
    eat_kw(c, Keyword::With)?;
    cut(eat_kw(c, Keyword::Syntax))?;
    cut(delimited(
        c,
        eat_lbrace,
        |c2| many1(c2, parse_syntax_token_or_group),
        eat_rbrace,
    ))
}

fn parse_syntax_token_or_group(c: &mut Cursor<'_>) -> PegResult<SyntaxTokenOrGroup> {
    let start_pos = c.pos();

    // OptionalGroup `[ TokenOrGroupSpec+ ]`
    if peek_kind(c, &TokenKind::LBracket) {
        let inner = delimited(
            c,
            eat_lbracket,
            |c2| many1(c2, parse_syntax_token_or_group),
            eat_rbracket,
        )?;
        return Ok(SyntaxTokenOrGroup::OptionalGroup(
            inner,
            c.span_since(start_pos),
        ));
    }

    // Literal `,`
    if peek_kind(c, &TokenKind::Comma) {
        let span = eat_comma(c)?;
        return Ok(SyntaxTokenOrGroup::Literal(",".to_owned(), span));
    }

    // PrimitiveFieldName (`&id`, `&Value`, ...)
    if matches!(
        c.peek(),
        Some(Token {
            kind: TokenKind::AmpUpperIdent(_) | TokenKind::AmpLowerIdent(_),
            ..
        })
    ) {
        let (name, _, span) = eat_amp_ident(c)?;
        return Ok(SyntaxTokenOrGroup::Field(name, span));
    }

    // Literal `word` (X.681 §7.9, §10.6 — includes allowed ASN.1 keywords like WITH, BY, UNIQUE)
    if let Some(tok) = c.peek() {
        if tok.is_syntax_word() {
            let word = tok.as_word_str().unwrap().to_owned();
            let span = tok.span;
            c.advance();
            return Ok(SyntaxTokenOrGroup::Literal(word, span));
        }
    }

    Err(c.expect_label("WITH SYNTAX literal, &field, or `[`"))
}

/// Softly parses a braced `ObjectSet ::= "{" ObjectSetSpec "}"` (X.681 §12.3).
///
/// If the tokens inside `{ ... }` do not form a valid `ObjectSetSpec`, rolls back softly so
/// callers (such as `ConstraintSpec` distinguishing `SimpleTableConstraint` from braced
/// `SingleValue`) can fall through to alternatives.
pub fn parse_object_set_soft(c: &mut Cursor<'_>) -> PegResult<ObjectSet> {
    let cp = c.checkpoint();
    let raw = capture_balanced_braces(c)?;
    let sub_eof = ByteSpan::empty(raw.span.end);
    let mut sub = TokenCursor::new(&raw.tokens, sub_eof);
    match parse_object_set_spec(&mut sub) {
        Ok(spec) if sub.is_eof() => Ok(ObjectSet {
            span: raw.span,
            spec,
            raw,
        }),
        _ => {
            c.rollback(cp);
            Err(c.expect_label("object set `{ ... }`"))
        }
    }
}

/// Parses a braced `ObjectSet ::= "{" ObjectSetSpec "}"`, committing inside `{ ... }`.
#[allow(dead_code)]
pub fn parse_object_set_committed(c: &mut Cursor<'_>) -> PegResult<ObjectSet> {
    let raw = capture_balanced_braces(c)?;
    let sub_eof = ByteSpan::empty(raw.span.end);
    let mut sub = TokenCursor::new(&raw.tokens, sub_eof);
    let spec = match parse_object_set_spec(&mut sub) {
        Ok(spec) => {
            if !sub.is_eof() {
                let err = sub.fatal("unexpected trailing token inside object set `{ ... }`");
                return Err(super::offset_sub_error(err, &raw));
            }
            spec
        }
        Err(err) => {
            let best = sub.into_best_error(err).into_fatal();
            return Err(super::offset_sub_error(best, &raw));
        }
    };
    Ok(ObjectSet {
        span: raw.span,
        spec,
        raw,
    })
}

/// Parses `ObjectSetSpec` (X.681 §12.3):
/// - `...` (empty extensible set)
/// - `..., AdditionalElementSetSpec`
/// - `RootElementSetSpec`
/// - `RootElementSetSpec, ...`
/// - `RootElementSetSpec, ..., AdditionalElementSetSpec`
pub fn parse_object_set_spec(c: &mut Cursor<'_>) -> PegResult<ObjectSetSpec> {
    let start_pos = c.pos();

    // Leading `...` (empty root extensible set `{ ... }` or `{ ..., ext }`)
    if peek_kind(c, &TokenKind::Ellipsis) {
        c.advance();
        let additional = if peek_kind(c, &TokenKind::Comma) {
            eat_comma(c)?;
            Some(parse_object_set_union(c)?)
        } else {
            None
        };
        return Ok(ObjectSetSpec {
            root: None,
            extensible: true,
            additional,
            span: c.span_since(start_pos),
        });
    }

    let root = parse_object_set_union(c)?;
    let mut extensible = false;
    let mut additional = None;

    if matches!(
        (c.peek(), c.peek_n(1)),
        (
            Some(Token {
                kind: TokenKind::Comma,
                ..
            }),
            Some(Token {
                kind: TokenKind::Ellipsis,
                ..
            }),
        )
    ) {
        c.advance(); // ','
        c.advance(); // '...'
        extensible = true;
        if peek_kind(c, &TokenKind::Comma) {
            eat_comma(c)?;
            additional = Some(parse_object_set_union(c)?);
        }
    }

    Ok(ObjectSetSpec {
        root: Some(root),
        extensible,
        additional,
        span: c.span_since(start_pos),
    })
}

fn parse_object_set_union(c: &mut Cursor<'_>) -> PegResult<ObjectSetExpr> {
    let first = parse_object_set_intersection(c)?;
    let mut items = vec![first];
    while peek_kind(c, &TokenKind::Pipe) || peek_kw(c, Keyword::Union) {
        c.advance();
        items.push(parse_object_set_intersection(c)?);
    }
    if items.len() == 1 {
        Ok(items.pop().unwrap())
    } else {
        Ok(ObjectSetExpr::Union(items))
    }
}

fn parse_object_set_intersection(c: &mut Cursor<'_>) -> PegResult<ObjectSetExpr> {
    let first = parse_object_set_except(c)?;
    let mut items = vec![first];
    while peek_kind(c, &TokenKind::Caret) || peek_kw(c, Keyword::Intersection) {
        c.advance();
        items.push(parse_object_set_except(c)?);
    }
    if items.len() == 1 {
        Ok(items.pop().unwrap())
    } else {
        Ok(ObjectSetExpr::Intersection(items))
    }
}

fn parse_object_set_except(c: &mut Cursor<'_>) -> PegResult<ObjectSetExpr> {
    let base = parse_object_set_atom(c)?;
    if peek_kw(c, Keyword::Except) {
        eat_kw(c, Keyword::Except)?;
        let excluded = parse_object_set_atom(c)?;
        Ok(ObjectSetExpr::Except {
            base: Box::new(base),
            excluded: Box::new(excluded),
        })
    } else {
        Ok(base)
    }
}

fn parse_object_set_atom(c: &mut Cursor<'_>) -> PegResult<ObjectSetExpr> {
    // Parenthesized sub-expression `( ObjectSetExpr )`
    if peek_kind(c, &TokenKind::LParen) {
        let inner = delimited(c, eat_lparen, parse_object_set_union, eat_rparen)?;
        return Ok(ObjectSetExpr::Element(ObjectSetElement::Parenthesized(
            Box::new(inner),
        )));
    }

    // Inline object `{ ... }` captured via `recover_balanced` for Phase 2 WITH SYNTAX
    if peek_kind(c, &TokenKind::LBrace) {
        let raw = capture_balanced_braces(c)?;
        return Ok(ObjectSetExpr::Element(ObjectSetElement::InlineObject(raw)));
    }

    // Named object / object set / parameterized / Object[Set]FromObjects (`ref.&field`)
    let start_pos = c.pos();
    let target = parse_defined_any_ref(c)?;
    let actual_params = if peek_kind(c, &TokenKind::LBrace) {
        opt(c, params::parse_actual_parameter_list)?
    } else {
        None
    };
    let field_path = opt(c, parse_dot_field_path)?.unwrap_or_default();
    Ok(ObjectSetExpr::Element(ObjectSetElement::Defined {
        target,
        params: actual_params,
        field_path,
        span: c.span_since(start_pos),
    }))
}
