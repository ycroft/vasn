//! ITU-T X.683 parameterization parsers (`ParameterList` and `ActualParameterList`).

use vasn_peg::{ByteSpan, PegResult, TokenCursor, cut, delimited, separated1};

use crate::ast::{ActualParameter, ActualParameterList, Parameter, ParameterList};
use crate::lexer::{Token, TokenKind};
use crate::parser::{
    Cursor, capture_balanced_braces, eat_any_ident, eat_colon, eat_comma, eat_lbrace, eat_rbrace,
    ioc, peek_kind, types, values,
};

/// Parses a formal `ParameterList ::= "{" Parameter "," + "}"` (X.683 §8.3).
pub fn parse_parameter_list(c: &mut Cursor<'_>) -> PegResult<ParameterList> {
    let start_pos = c.pos();
    let params = delimited(
        c,
        eat_lbrace,
        |c2| separated1(c2, parse_parameter, eat_comma),
        eat_rbrace,
    )?;
    Ok(ParameterList {
        params,
        span: c.span_since(start_pos),
    })
}

/// Parses a single formal parameter (`[ParamGovernor ":"] DummyReference`, X.683 §8.3).
fn parse_parameter(c: &mut Cursor<'_>) -> PegResult<Parameter> {
    let start_pos = c.pos();

    // Ungoverned `DummyReference`: bare identifier immediately followed by `,` or `}`.
    if matches!(
        (c.peek(), c.peek_n(1)),
        (
            Some(Token {
                kind: TokenKind::UpperIdent(_) | TokenKind::LowerIdent(_),
                ..
            }),
            Some(Token {
                kind: TokenKind::Comma | TokenKind::RBrace,
                ..
            }),
        )
    ) {
        let (dummy_ref, span) = eat_any_ident(c)?;
        return Ok(Parameter {
            governor: None,
            dummy_ref,
            span,
        });
    }

    // Governed parameter: `ParamGovernor ":" DummyReference`.
    let governor = types::parse_type(c)?;
    cut(eat_colon(c))?;
    let (dummy_ref, _) = cut(eat_any_ident(c))?;
    Ok(Parameter {
        governor: Some(governor),
        dummy_ref,
        span: c.span_since(start_pos),
    })
}

/// Parses an instantiation `ActualParameterList ::= "{" ActualParameter "," + "}"` (X.683 §9.5).
pub fn parse_actual_parameter_list(c: &mut Cursor<'_>) -> PegResult<ActualParameterList> {
    let start_pos = c.pos();
    let params = delimited(
        c,
        eat_lbrace,
        |c2| separated1(c2, parse_actual_parameter, eat_comma),
        eat_rbrace,
    )?;
    Ok(ActualParameterList {
        params,
        span: c.span_since(start_pos),
    })
}

/// Parses a single `ActualParameter` (X.683 §9.5):
/// - `{ ... }` (`ObjectSet` / `ValueSet` / inline `Object` — e.g. `{{ IEsSetParam }}`);
/// - `Value` (literals, lower-case `DefinedValue`, `Module.val`);
/// - `Type` / `DefinedObjectClass`.
fn parse_actual_parameter(c: &mut Cursor<'_>) -> PegResult<ActualParameter> {
    // 1. Braced `{ ... }` actual parameter (ValueSet, ObjectSet, or inline Object).
    if peek_kind(c, &TokenKind::LBrace) {
        let raw = capture_balanced_braces(c)?;
        let sub_eof = ByteSpan::empty(raw.span.end);
        let mut sub = TokenCursor::new(&raw.tokens, sub_eof);
        let object_set = match ioc::parse_object_set_spec(&mut sub) {
            Ok(spec) if sub.is_eof() => Some(spec),
            _ => None,
        };
        return Ok(ActualParameter::Braced { object_set, raw });
    }

    // 2. Unambiguous Value (numbers, strings, TRUE/FALSE/NULL, lower-case value ref, Mod.val).
    if values::starts_unambiguous_value(c) {
        let val = values::parse_value(c)?;
        return Ok(ActualParameter::Value(val));
    }

    // 3. Otherwise Type or DefinedObjectClass.
    let ty = types::parse_type(c)?;
    Ok(ActualParameter::Type(ty))
}
