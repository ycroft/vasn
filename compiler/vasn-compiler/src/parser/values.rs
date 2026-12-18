//! ITU-T X.680 value notation & OID component parsers.

use vasn_peg::{ByteSpan, PegResult, TokenCursor, cut, delimited, many1, opt, separated1};

use crate::ast::{BracedValue, IntLiteral, OidComponent, Value, ValueKind};
use crate::lexer::{Keyword, Token, TokenKind};
use crate::parser::{
    Cursor, capture_balanced_braces, eat_colon, eat_comma, eat_kw, eat_lower_ident, eat_lparen,
    eat_number, eat_rparen, params, parse_defined_lower_ref, parse_dot_field_path, peek_kind,
    peek_kw, types,
};

/// Parses a single `ObjIdComponents` / `DefinitiveObjIdComponent` item (X.680 §13.1, §32.3).
pub fn parse_oid_component(c: &mut Cursor<'_>) -> PegResult<OidComponent> {
    let start_pos = c.pos();
    // `name (number)` or `name (definedValue)`
    if matches!(
        (c.peek(), c.peek_n(1)),
        (
            Some(Token {
                kind: TokenKind::LowerIdent(_),
                ..
            }),
            Some(Token {
                kind: TokenKind::LParen,
                ..
            }),
        )
    ) {
        let (name, _) = eat_lower_ident(c)?;
        enum Arg {
            Num(IntLiteral),
            Ref(crate::ast::DefinedRef),
        }
        let arg = delimited(
            c,
            eat_lparen,
            |c2| {
                if matches!(
                    c2.peek(),
                    Some(Token {
                        kind: TokenKind::Number(_),
                        ..
                    })
                ) {
                    let (n, _) = eat_number(c2)?;
                    Ok(Arg::Num(n))
                } else {
                    let r = parse_defined_lower_ref(c2)?;
                    Ok(Arg::Ref(r))
                }
            },
            eat_rparen,
        )?;
        let span = c.span_since(start_pos);
        return Ok(match arg {
            Arg::Num(number) => OidComponent::NameAndNumber { name, number, span },
            Arg::Ref(value) => OidComponent::NameAndDefinedValue { name, value, span },
        });
    }

    // `number`
    if matches!(
        c.peek(),
        Some(Token {
            kind: TokenKind::Number(_),
            ..
        })
    ) {
        let (num, span) = eat_number(c)?;
        return Ok(OidComponent::Number(num, span));
    }

    // `identifier` or `Module.val`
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
        let def = parse_defined_lower_ref(c)?;
        return Ok(OidComponent::NameOrRef(def));
    }

    Err(c.expect_label("OID component"))
}

/// Parses `{ ObjIdComponents+ }` (used for module `DefinitiveOID` and `AssignedIdentifier`).
pub fn parse_braced_oid(c: &mut Cursor<'_>) -> PegResult<(Vec<OidComponent>, ByteSpan)> {
    let start_pos = c.pos();
    let components = delimited(
        c,
        super::eat_lbrace,
        |c2| many1(c2, parse_oid_component),
        super::eat_rbrace,
    )?;
    Ok((components, c.span_since(start_pos)))
}

/// Returns `true` if the next token unambiguously starts an ASN.1 `Value` (excluding open-type
/// `Type : Value` which starts with a type).
pub(crate) fn starts_unambiguous_value(c: &Cursor<'_>) -> bool {
    match c.peek().map(|t| &t.kind) {
        Some(
            TokenKind::Keyword(
                Keyword::True
                | Keyword::False
                | Keyword::Null
                | Keyword::PlusInfinity
                | Keyword::MinusInfinity
                | Keyword::NotANumber
                | Keyword::Containing,
            )
            | TokenKind::Number(_)
            | TokenKind::RealNumber(_)
            | TokenKind::Minus
            | TokenKind::BString(_)
            | TokenKind::HString(_)
            | TokenKind::CString(_)
            | TokenKind::LBrace,
        ) => true,
        Some(TokenKind::LowerIdent(_)) => {
            // Exclude SelectionType `id < Type`
            !matches!(
                c.peek_n(1),
                Some(Token {
                    kind: TokenKind::LAngle,
                    ..
                })
            )
        }
        Some(TokenKind::UpperIdent(_)) => {
            // ExternalValueReference `Module.val`
            matches!(
                (c.peek_n(1), c.peek_n(2)),
                (
                    Some(Token {
                        kind: TokenKind::Dot,
                        ..
                    }),
                    Some(Token {
                        kind: TokenKind::LowerIdent(_),
                        ..
                    }),
                )
            )
        }
        _ => false,
    }
}

/// Parses an ASN.1 basic value expression (`Value`, X.680 §17–§48).
pub fn parse_value(c: &mut Cursor<'_>) -> PegResult<Value> {
    let start_pos = c.pos();

    // Keywords: TRUE, FALSE, NULL, PLUS-INFINITY, MINUS-INFINITY, NOT-A-NUMBER, CONTAINING
    if peek_kw(c, Keyword::True) {
        let span = eat_kw(c, Keyword::True)?;
        return Ok(Value {
            kind: ValueKind::Boolean(true),
            span,
        });
    }
    if peek_kw(c, Keyword::False) {
        let span = eat_kw(c, Keyword::False)?;
        return Ok(Value {
            kind: ValueKind::Boolean(false),
            span,
        });
    }
    if peek_kw(c, Keyword::Null) {
        let span = eat_kw(c, Keyword::Null)?;
        return Ok(Value {
            kind: ValueKind::Null,
            span,
        });
    }
    if peek_kw(c, Keyword::PlusInfinity) {
        let span = eat_kw(c, Keyword::PlusInfinity)?;
        return Ok(Value {
            kind: ValueKind::PlusInfinity,
            span,
        });
    }
    if peek_kw(c, Keyword::MinusInfinity) {
        let span = eat_kw(c, Keyword::MinusInfinity)?;
        return Ok(Value {
            kind: ValueKind::MinusInfinity,
            span,
        });
    }
    if peek_kw(c, Keyword::NotANumber) {
        let span = eat_kw(c, Keyword::NotANumber)?;
        return Ok(Value {
            kind: ValueKind::NotANumber,
            span,
        });
    }
    if peek_kw(c, Keyword::Containing) {
        eat_kw(c, Keyword::Containing)?;
        let inner = cut(parse_value(c))?;
        return Ok(Value {
            kind: ValueKind::Containing(Box::new(inner)),
            span: c.span_since(start_pos),
        });
    }

    // Literals: Number, RealNumber, Minus + Number/RealNumber, BString, HString, CString
    if let Some(tok) = c.peek() {
        match &tok.kind {
            TokenKind::Number(digits) => {
                let lit = IntLiteral::from_signed_digits(false, digits);
                let span = tok.span;
                c.advance();
                return Ok(Value {
                    kind: ValueKind::Integer(lit),
                    span,
                });
            }
            TokenKind::RealNumber(r) => {
                let s = r.clone();
                let span = tok.span;
                c.advance();
                return Ok(Value {
                    kind: ValueKind::Real(s),
                    span,
                });
            }
            TokenKind::BString(b) => {
                let s = b.clone();
                let span = tok.span;
                c.advance();
                return Ok(Value {
                    kind: ValueKind::BitString(s),
                    span,
                });
            }
            TokenKind::HString(h) => {
                let s = h.clone();
                let span = tok.span;
                c.advance();
                return Ok(Value {
                    kind: ValueKind::HexString(s),
                    span,
                });
            }
            TokenKind::CString(s) => {
                let s = s.clone();
                let span = tok.span;
                c.advance();
                return Ok(Value {
                    kind: ValueKind::CharString(s),
                    span,
                });
            }
            TokenKind::Minus => {
                c.advance();
                match c.peek() {
                    Some(Token {
                        kind: TokenKind::Number(digits),
                        ..
                    }) => {
                        let lit = IntLiteral::from_signed_digits(true, digits);
                        c.advance();
                        return Ok(Value {
                            kind: ValueKind::Integer(lit),
                            span: c.span_since(start_pos),
                        });
                    }
                    Some(Token {
                        kind: TokenKind::RealNumber(r),
                        ..
                    }) => {
                        let s = format!("-{r}");
                        c.advance();
                        return Ok(Value {
                            kind: ValueKind::Real(s),
                            span: c.span_since(start_pos),
                        });
                    }
                    _ => {
                        return Err(c.fatal("expected numeric literal after `-`"));
                    }
                }
            }
            TokenKind::LBrace => {
                return parse_braced_value(c);
            }
            TokenKind::LowerIdent(_) => {
                // `identifier : Value` (CHOICE value, X.680 §29.11)
                if matches!(
                    c.peek_n(1),
                    Some(Token {
                        kind: TokenKind::Colon,
                        ..
                    })
                ) {
                    let (alt, _) = eat_lower_ident(c)?;
                    eat_colon(c)?;
                    let val = cut(parse_value(c))?;
                    return Ok(Value {
                        kind: ValueKind::Choice {
                            alternative: alt,
                            value: Box::new(val),
                        },
                        span: c.span_since(start_pos),
                    });
                }

                // `DefinedValue`, `ParameterizedValue`, or `ValueFromObject`
                let target = parse_defined_lower_ref(c)?;
                let actual_params = if peek_kind(c, &TokenKind::LBrace) {
                    opt(c, params::parse_actual_parameter_list)?
                } else {
                    None
                };
                let field_path = opt(c, parse_dot_field_path)?.unwrap_or_default();
                return Ok(Value {
                    kind: ValueKind::Defined {
                        target,
                        params: actual_params,
                        field_path,
                    },
                    span: c.span_since(start_pos),
                });
            }
            TokenKind::UpperIdent(_) => {
                // ExternalValueReference `Module.val`
                if matches!(
                    (c.peek_n(1), c.peek_n(2)),
                    (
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
                    let target = parse_defined_lower_ref(c)?;
                    let actual_params = if peek_kind(c, &TokenKind::LBrace) {
                        opt(c, params::parse_actual_parameter_list)?
                    } else {
                        None
                    };
                    let field_path = opt(c, parse_dot_field_path)?.unwrap_or_default();
                    return Ok(Value {
                        kind: ValueKind::Defined {
                            target,
                            params: actual_params,
                            field_path,
                        },
                        span: c.span_since(start_pos),
                    });
                }
            }
            _ => {}
        }
    }

    // Fallback: OpenTypeFieldVal `Type ":" Value` (X.681 §14.6).
    // Softly try parsing a Type followed by `:`; roll back if `:` is absent so callers like
    // `SubtypeElement` can try `ContainedSubtype`.
    let cp = c.checkpoint();
    if let Ok(ty) = types::parse_type(c) {
        if peek_kind(c, &TokenKind::Colon) {
            eat_colon(c)?;
            let val = cut(parse_value(c))?;
            return Ok(Value {
                kind: ValueKind::OpenType {
                    ty: Box::new(ty),
                    value: Box::new(val),
                },
                span: c.span_since(start_pos),
            });
        }
    }
    c.rollback(cp);
    Err(c.expect_label("ASN.1 value"))
}

/// Parses a braced `{ ... }` value (empty, named component values, value list, OID, or raw).
fn parse_braced_value(c: &mut Cursor<'_>) -> PegResult<Value> {
    let raw = capture_balanced_braces(c)?;
    let span = raw.span;
    if raw.tokens.is_empty() {
        return Ok(Value {
            kind: ValueKind::Braced(BracedValue::Empty),
            span,
        });
    }

    let sub_eof = ByteSpan::empty(span.end);

    // 1. Try OID `{ itu-t(0) identified-organization(4) ... }` — note: OID components are
    // whitespace-separated (no commas), so check OID before NamedValues when no commas exist.
    let has_comma = raw.tokens.iter().any(|t| t.kind == TokenKind::Comma);
    if !has_comma {
        let mut sub = TokenCursor::new(&raw.tokens, sub_eof);
        if let Ok(oid) = many1(&mut sub, parse_oid_component) {
            if sub.is_eof() && oid.len() >= 2 {
                return Ok(Value {
                    kind: ValueKind::Braced(BracedValue::Oid(oid)),
                    span,
                });
            }
        }
    }

    // 2. Try NamedValues `{ id1 val1, id2 val2 }`
    {
        let mut sub = TokenCursor::new(&raw.tokens, sub_eof);
        let res = separated1(
            &mut sub,
            |sc| {
                let (name, _) = eat_lower_ident(sc)?;
                let val = parse_value(sc)?;
                Ok((name, val))
            },
            eat_comma,
        );
        if let Ok(pairs) = res {
            if sub.is_eof() {
                return Ok(Value {
                    kind: ValueKind::Braced(BracedValue::NamedValues(pairs)),
                    span,
                });
            }
        }
    }

    // 3. Try ValueList `{ val1, val2, ... }`
    {
        let mut sub = TokenCursor::new(&raw.tokens, sub_eof);
        if let Ok(vals) = separated1(&mut sub, parse_value, eat_comma) {
            if sub.is_eof() {
                return Ok(Value {
                    kind: ValueKind::Braced(BracedValue::ValueList(vals)),
                    span,
                });
            }
        }
    }

    // 4. Single-component OID fallback or raw balanced tokens
    Ok(Value {
        kind: ValueKind::Braced(BracedValue::Raw(raw)),
        span,
    })
}
