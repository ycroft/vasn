//! ITU-T X.680 (§49–§53) subtype constraints & X.682 (§6–§11) general/table/component-relation
//! /contents constraint parsers.

use vasn_peg::{PegResult, cut, delimited, opt, separated1};

use crate::ast::{
    AtNotation, AtScope, Constraint, ConstraintSpec, ElementSetSpec, ElementSetSpecs,
    ExceptionSpec, NamedConstraint, PresenceConstraint, RangeEndpoint, SubtypeElement,
};
use crate::lexer::{Keyword, Token, TokenKind};
use crate::parser::{
    Cursor, capture_balanced_braces, eat_at, eat_bang, eat_colon, eat_comma, eat_dot, eat_ellipsis,
    eat_kw, eat_langle, eat_lbrace, eat_lower_ident, eat_lparen, eat_range, eat_rbrace, eat_rparen,
    eat_signed_number, ioc, parse_defined_lower_ref, peek_kind, peek_kw, types, values,
};

/// Parses a parenthesized constraint `Constraint ::= "(" ConstraintSpec [ExceptionSpec] ")"`
/// (X.680 §49.6).
pub fn parse_constraint(c: &mut Cursor<'_>) -> PegResult<Constraint> {
    let start_pos = c.pos();
    let (spec, exception) = delimited(
        c,
        eat_lparen,
        |c2| {
            let spec = parse_constraint_spec(c2)?;
            let exc = opt(c2, parse_exception_spec)?;
            Ok((spec, exc))
        },
        eat_rparen,
    )?;
    Ok(Constraint {
        spec,
        exception,
        span: c.span_since(start_pos),
    })
}

/// Parses `ConstraintSpec ::= GeneralConstraint | SubtypeConstraint`.
fn parse_constraint_spec(c: &mut Cursor<'_>) -> PegResult<ConstraintSpec> {
    // 1. X.682 §11 ContentsConstraint: `CONTAINING Type [ENCODED BY Value]` | `ENCODED BY Value`
    if peek_kw(c, Keyword::Containing) {
        eat_kw(c, Keyword::Containing)?;
        let ty = cut(types::parse_type(c))?;
        let encoded_by = if peek_kw(c, Keyword::Encoded) {
            eat_kw(c, Keyword::Encoded)?;
            cut(eat_kw(c, Keyword::By))?;
            Some(Box::new(cut(values::parse_value(c))?))
        } else {
            None
        };
        return Ok(ConstraintSpec::Contents {
            containing: Some(Box::new(ty)),
            encoded_by,
        });
    }
    if peek_kw(c, Keyword::Encoded) {
        eat_kw(c, Keyword::Encoded)?;
        cut(eat_kw(c, Keyword::By))?;
        let val = cut(values::parse_value(c))?;
        return Ok(ConstraintSpec::Contents {
            containing: None,
            encoded_by: Some(Box::new(val)),
        });
    }

    // 2. X.682 §9 UserDefinedConstraint: `CONSTRAINED BY { ... }`
    if peek_kw(c, Keyword::Constrained) {
        eat_kw(c, Keyword::Constrained)?;
        cut(eat_kw(c, Keyword::By))?;
        let raw_params = cut(capture_balanced_braces(c))?;
        return Ok(ConstraintSpec::UserDefined { raw_params });
    }

    // 3. X.682 §10 TableConstraint (`({Set}{@field})` or `({Set})`)
    if peek_kind(c, &TokenKind::LBrace) {
        let cp = c.checkpoint();
        if let Ok(obj_set) = ioc::parse_object_set_soft(c) {
            // ComponentRelationConstraint: `{ DefinedObjectSet } { AtNotation,+ }`
            if peek_kind(c, &TokenKind::LBrace) {
                let at_notations = cut(delimited(
                    c,
                    eat_lbrace,
                    |c2| separated1(c2, parse_at_notation, eat_comma),
                    eat_rbrace,
                ))?;
                return Ok(ConstraintSpec::ComponentRelation {
                    object_set: obj_set,
                    at_notations,
                });
            }
            // SimpleTableConstraint: `{ ObjectSet }` (X.681 §14.3 gives precedence over SingleValue)
            if peek_kind(c, &TokenKind::RParen) || peek_kind(c, &TokenKind::Bang) {
                return Ok(ConstraintSpec::SimpleTable(obj_set));
            }
        }
        c.rollback(cp);
    }

    // 4. X.680 §50 SubtypeConstraint (`ElementSetSpecs`)
    let specs = parse_element_set_specs(c)?;
    Ok(ConstraintSpec::Subtype(specs))
}

/// Parses `AtNotation` (X.682 §10.7–§10.10):
/// - `@id1.id2` -> `AtScope::Outermost`
/// - `@.id` -> `AtScope::Relative { up_levels: 0 }`
/// - `@..id` -> `AtScope::Relative { up_levels: 1 }`
/// - `@...id` -> `AtScope::Relative { up_levels: 2 }`
pub fn parse_at_notation(c: &mut Cursor<'_>) -> PegResult<AtNotation> {
    let start_pos = c.pos();
    eat_at(c)?;

    // Count consecutive `.`, `..`, `...` tokens immediately after `@`.
    let mut total_dots: u32 = 0;
    loop {
        match c.peek().map(|t| &t.kind) {
            Some(TokenKind::Dot) => {
                c.advance();
                total_dots += 1;
            }
            Some(TokenKind::Range) => {
                c.advance();
                total_dots += 2;
            }
            Some(TokenKind::Ellipsis) => {
                c.advance();
                total_dots += 3;
            }
            _ => break,
        }
    }

    let scope = if total_dots == 0 {
        AtScope::Outermost
    } else {
        AtScope::Relative {
            up_levels: total_dots - 1,
        }
    };

    let path = cut(separated1(
        c,
        |c2| eat_lower_ident(c2).map(|(s, _)| s),
        eat_dot,
    ))?;

    Ok(AtNotation {
        scope,
        path,
        span: c.span_since(start_pos),
    })
}

/// Parses `ElementSetSpecs` (X.680 §50.1):
/// `RootElementSetSpec ["," "..." ["," AdditionalElementSetSpec]]`.
pub fn parse_element_set_specs(c: &mut Cursor<'_>) -> PegResult<ElementSetSpecs> {
    let start_pos = c.pos();
    let root = parse_element_set_spec(c)?;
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
            additional = Some(cut(parse_element_set_spec(c))?);
        }
    }

    Ok(ElementSetSpecs {
        root,
        extensible,
        additional,
        span: c.span_since(start_pos),
    })
}

/// Parses `ElementSetSpec ::= ALL Exclusions | Unions` (X.680 §50.1).
pub fn parse_element_set_spec(c: &mut Cursor<'_>) -> PegResult<ElementSetSpec> {
    if peek_kw(c, Keyword::All) {
        eat_kw(c, Keyword::All)?;
        cut(eat_kw(c, Keyword::Except))?;
        let excluded = cut(parse_subtype_element_as_spec(c))?;
        return Ok(ElementSetSpec::AllExcept(Box::new(excluded)));
    }
    parse_unions(c)
}

fn parse_unions(c: &mut Cursor<'_>) -> PegResult<ElementSetSpec> {
    let first = parse_intersections(c)?;
    let mut items = vec![first];
    while peek_kind(c, &TokenKind::Pipe) || peek_kw(c, Keyword::Union) {
        c.advance();
        items.push(cut(parse_intersections(c))?);
    }
    if items.len() == 1 {
        Ok(items.pop().unwrap())
    } else {
        Ok(ElementSetSpec::Union(items))
    }
}

fn parse_intersections(c: &mut Cursor<'_>) -> PegResult<ElementSetSpec> {
    let first = parse_intersection_elements(c)?;
    let mut items = vec![first];
    while peek_kind(c, &TokenKind::Caret) || peek_kw(c, Keyword::Intersection) {
        c.advance();
        items.push(cut(parse_intersection_elements(c))?);
    }
    if items.len() == 1 {
        Ok(items.pop().unwrap())
    } else {
        Ok(ElementSetSpec::Intersection(items))
    }
}

fn parse_intersection_elements(c: &mut Cursor<'_>) -> PegResult<ElementSetSpec> {
    let base = parse_subtype_element_as_spec(c)?;
    if peek_kw(c, Keyword::Except) {
        eat_kw(c, Keyword::Except)?;
        let excluded = cut(parse_subtype_element_as_spec(c))?;
        Ok(ElementSetSpec::Except {
            base: Box::new(base),
            excluded: Box::new(excluded),
        })
    } else {
        Ok(base)
    }
}

fn parse_subtype_element_as_spec(c: &mut Cursor<'_>) -> PegResult<ElementSetSpec> {
    Ok(ElementSetSpec::Element(Box::new(parse_subtype_element(c)?)))
}

/// Parses an atomic `SubtypeElement` or parenthesized `ElementSetSpec` (X.680 §51).
fn parse_subtype_element(c: &mut Cursor<'_>) -> PegResult<SubtypeElement> {
    // 1. Parenthesized `ElementSetSpec`: `(` ElementSetSpec `)`
    if peek_kind(c, &TokenKind::LParen) {
        let inner = delimited(c, eat_lparen, parse_element_set_spec, eat_rparen)?;
        return Ok(SubtypeElement::Parenthesized(Box::new(inner)));
    }

    // 2. `SIZE Constraint` (§51.5)
    if peek_kw(c, Keyword::Size) {
        eat_kw(c, Keyword::Size)?;
        let inner = cut(parse_constraint(c))?;
        return Ok(SubtypeElement::Size(Box::new(inner)));
    }

    // 3. `FROM Constraint` (`PermittedAlphabet`, §51.7)
    if peek_kw(c, Keyword::From) {
        eat_kw(c, Keyword::From)?;
        let inner = cut(parse_constraint(c))?;
        return Ok(SubtypeElement::PermittedAlphabet(Box::new(inner)));
    }

    // 4. `WITH COMPONENT Constraint` / `WITH COMPONENTS { ... }` (§51.8)
    if peek_kw(c, Keyword::With) {
        eat_kw(c, Keyword::With)?;
        if peek_kw(c, Keyword::Component) {
            eat_kw(c, Keyword::Component)?;
            let inner = cut(parse_constraint(c))?;
            return Ok(SubtypeElement::WithComponent(Box::new(inner)));
        }
        if peek_kw(c, Keyword::Components) {
            let start_pos = c.pos();
            eat_kw(c, Keyword::Components)?;
            let (partial, components) = cut(delimited(
                c,
                eat_lbrace,
                parse_with_components_body,
                eat_rbrace,
            ))?;
            return Ok(SubtypeElement::WithComponents {
                partial,
                components,
                span: c.span_since(start_pos),
            });
        }
        return Err(c.fatal("expected `COMPONENT` or `COMPONENTS` after `WITH`"));
    }

    // 5. `PATTERN Value` (§51.9)
    if peek_kw(c, Keyword::Pattern) {
        eat_kw(c, Keyword::Pattern)?;
        let val = cut(values::parse_value(c))?;
        return Ok(SubtypeElement::Pattern(val));
    }

    // 6. `INCLUDES Type` (`ContainedSubtype`, §51.3)
    if peek_kw(c, Keyword::Includes) {
        eat_kw(c, Keyword::Includes)?;
        let ty = cut(types::parse_type(c))?;
        return Ok(SubtypeElement::ContainedSubtype {
            includes: true,
            ty: Box::new(ty),
        });
    }

    // 7. `ValueRange` (`LowerEndpoint ["<"] ".." ["<"] UpperEndpoint`, §51.4)
    if let Some(range) = try_parse_value_range(c)? {
        return Ok(range);
    }

    // 8. `SingleValue` (unambiguous values) vs `ContainedSubtype` (bare `Type`)
    if values::starts_unambiguous_value(c) {
        let val = values::parse_value(c)?;
        return Ok(SubtypeElement::SingleValue(val));
    }

    // Try `Type` (which covers `ContainedSubtype` without `INCLUDES`, `TypeConstraint` on open
    // types, AND `OpenTypeFieldVal` `Type : Value` if followed by `:`).
    let cp = c.checkpoint();
    if let Ok(ty) = types::parse_type(c) {
        if peek_kind(c, &TokenKind::Colon) {
            let start_span = ty.span;
            eat_colon(c)?;
            let val = cut(values::parse_value(c))?;
            let span = start_span.merge(val.span);
            return Ok(SubtypeElement::SingleValue(crate::ast::Value {
                kind: crate::ast::ValueKind::OpenType {
                    ty: Box::new(ty),
                    value: Box::new(val),
                },
                span,
            }));
        }
        return Ok(SubtypeElement::ContainedSubtype {
            includes: false,
            ty: Box::new(ty),
        });
    }
    c.rollback(cp);

    Err(c.expect_label("subtype constraint element"))
}

/// Attempts to parse `ValueRange ::= LowerEndpoint ["<"] ".." ["<"] UpperEndpoint`.
///
/// Returns `Ok(None)` softly (with full rollback) if no `..` follows the lower endpoint.
/// Commits via `cut` once `MIN` or `..` is seen, giving pinpoint errors on `0..)`.
fn try_parse_value_range(c: &mut Cursor<'_>) -> PegResult<Option<SubtypeElement>> {
    let start_pos = c.pos();
    let cp = c.checkpoint();

    let (lower, must_be_range) = if peek_kw(c, Keyword::Min) {
        eat_kw(c, Keyword::Min)?;
        (RangeEndpoint::Min, true)
    } else if values::starts_unambiguous_value(c) {
        match values::parse_value(c) {
            Ok(v) => (RangeEndpoint::Value(v), false),
            Err(err) if err.is_fatal => return Err(err),
            Err(_) => {
                c.rollback(cp);
                return Ok(None);
            }
        }
    } else {
        return Ok(None);
    };

    let lower_exclusive = if peek_kind(c, &TokenKind::LAngle) {
        eat_langle(c)?;
        true
    } else {
        false
    };

    if !peek_kind(c, &TokenKind::Range) {
        if must_be_range {
            return Err(c.fatal("expected `..` after `MIN` in value range constraint"));
        }
        c.rollback(cp);
        return Ok(None);
    }

    // Committed to ValueRange once `..` is matched!
    eat_range(c)?;

    let upper_exclusive = if peek_kind(c, &TokenKind::LAngle) {
        eat_langle(c)?;
        true
    } else {
        false
    };

    let upper = if peek_kw(c, Keyword::Max) {
        eat_kw(c, Keyword::Max)?;
        RangeEndpoint::Max
    } else {
        let val = cut(values::parse_value(c))?;
        RangeEndpoint::Value(val)
    };

    Ok(Some(SubtypeElement::ValueRange {
        lower,
        lower_exclusive,
        upper,
        upper_exclusive,
        span: c.span_since(start_pos),
    }))
}

fn parse_with_components_body(c: &mut Cursor<'_>) -> PegResult<(bool, Vec<NamedConstraint>)> {
    let partial = if peek_kind(c, &TokenKind::Ellipsis) {
        eat_ellipsis(c)?;
        cut(eat_comma(c))?;
        true
    } else {
        false
    };
    let components = separated1(c, parse_named_constraint, eat_comma)?;
    Ok((partial, components))
}

fn parse_named_constraint(c: &mut Cursor<'_>) -> PegResult<NamedConstraint> {
    let start_pos = c.pos();
    let (name, _) = eat_lower_ident(c)?;
    let constraint = if peek_kind(c, &TokenKind::LParen) {
        Some(parse_constraint(c)?)
    } else {
        None
    };
    let presence = if peek_kw(c, Keyword::Present) {
        eat_kw(c, Keyword::Present)?;
        Some(PresenceConstraint::Present)
    } else if peek_kw(c, Keyword::Absent) {
        eat_kw(c, Keyword::Absent)?;
        Some(PresenceConstraint::Absent)
    } else if peek_kw(c, Keyword::Optional) {
        eat_kw(c, Keyword::Optional)?;
        Some(PresenceConstraint::Optional)
    } else {
        None
    };
    Ok(NamedConstraint {
        name,
        constraint,
        presence,
        span: c.span_since(start_pos),
    })
}

/// Parses `ExceptionSpec ::= "!" (SignedNumber | DefinedValue | Type ":" Value)` (X.680 §53.4).
pub fn parse_exception_spec(c: &mut Cursor<'_>) -> PegResult<ExceptionSpec> {
    let start_pos = c.pos();
    eat_bang(c)?;

    // `! SignedNumber`
    if matches!(
        c.peek(),
        Some(Token {
            kind: TokenKind::Number(_) | TokenKind::Minus,
            ..
        })
    ) {
        let (num, _) = cut(eat_signed_number(c))?;
        return Ok(ExceptionSpec::SignedNumber(num, c.span_since(start_pos)));
    }

    // `! DefinedValue` (lower-case ident or `Module.lower`)
    if matches!(
        c.peek(),
        Some(Token {
            kind: TokenKind::LowerIdent(_),
            ..
        })
    ) || matches!(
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
    ) {
        let def = cut(parse_defined_lower_ref(c))?;
        return Ok(ExceptionSpec::DefinedValue(def));
    }

    // `! Type ":" Value`
    let ty = cut(types::parse_type(c))?;
    cut(eat_colon(c))?;
    let val = cut(values::parse_value(c))?;
    Ok(ExceptionSpec::TypedValue {
        ty: Box::new(ty),
        value: Box::new(val),
        span: c.span_since(start_pos),
    })
}
