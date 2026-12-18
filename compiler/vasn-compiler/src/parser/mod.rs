//! ITU-T X.680–X.683 ASN.1 parser built on [`vasn_peg`].
//!
//! Uses LL(1) prediction, explicit [`vasn_peg::cut`] commit points, bounded backtracking via
//! [`vasn_peg::peg_choice!`], and Phase 1 balanced-brace token capture via
//! [`vasn_peg::recover_balanced`].

pub mod constraints;
pub mod ioc;
pub mod module;
pub mod params;
pub mod types;
pub mod values;

use std::fmt;

use vasn_peg::{ByteSpan, PegError, PegResult, TokenCursor, recover_balanced};

use crate::ast::{DefinedRef, IntLiteral, ModuleDef, RawTokenSlice};
use crate::lexer::{Keyword, LexError, Token, TokenKind, lex, line_col};

/// Cursor alias used across all ASN.1 parser modules.
pub type Cursor<'a> = TokenCursor<'a, Token>;

/// Rich diagnostic error returned by [`parse_module`] and [`parse_modules`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseError {
    /// Optional source file name (set by [`parse_modules`] or [`parse_module_named`]).
    pub file: Option<String>,
    /// Source byte span of the offending token or lexical item.
    pub span: ByteSpan,
    /// 1-based line number in the source buffer.
    pub line: usize,
    /// 1-based column number in the source buffer.
    pub col: usize,
    /// Diagnostic message (including expected tokens or lex error details).
    pub message: String,
    /// Underlying source line snippet for visual diagnostics, if available.
    pub source_line: Option<String>,
    /// Underlying error kind (`Lex` vs `Syntax`).
    pub kind: ParseErrorKind,
}

/// Distinguishes lexical failures from syntax failures inside [`ParseError`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParseErrorKind {
    /// Failure produced by [`lex`].
    Lex(Box<LexError>),
    /// Failure produced by `vasn-peg`.
    Syntax(Box<PegError>),
}

impl ParseError {
    /// Builds a [`ParseError`] from a [`LexError`].
    pub fn from_lex(file: Option<String>, source: &str, err: LexError) -> Self {
        let source_line = extract_source_line(source, err.line);
        Self {
            file,
            span: err.span,
            line: err.line,
            col: err.col,
            message: err.message.clone(),
            source_line,
            kind: ParseErrorKind::Lex(Box::new(err)),
        }
    }

    /// Builds a [`ParseError`] from a `vasn-peg` [`PegError`].
    pub fn from_peg(
        file: Option<String>,
        source: &str,
        tokens: &[Token],
        err: PegError,
    ) -> Self {
        let (line, col) = line_col(source, err.span.start);
        let source_line = extract_source_line(source, line);
        let found = tokens
            .get(err.token_pos)
            .map(|t| format!("found {}", describe_token(&t.kind)))
            .unwrap_or_else(|| "found end of input".to_owned());

        let msg = if let Some(custom) = &err.message {
            if err.expected.is_empty() {
                format!("{custom} ({found})")
            } else {
                format!(
                    "{custom} (expected {}; {found})",
                    format_expected(&err.expected)
                )
            }
        } else if !err.expected.is_empty() {
            format!("expected {}, {found}", format_expected(&err.expected))
        } else {
            format!("unexpected token ({found})")
        };

        Self {
            file,
            span: err.span,
            line,
            col,
            message: msg,
            source_line,
            kind: ParseErrorKind::Syntax(Box::new(err)),
        }
    }
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(file) = &self.file {
            write!(f, "{file}:{}:{}: {}", self.line, self.col, self.message)?;
        } else {
            write!(f, "{}:{}: {}", self.line, self.col, self.message)?;
        }
        if let Some(snippet) = &self.source_line {
            write!(f, "\n  | {snippet}")?;
        }
        Ok(())
    }
}

impl std::error::Error for ParseError {}

fn extract_source_line(source: &str, line: usize) -> Option<String> {
    if line == 0 {
        return None;
    }
    source.lines().nth(line - 1).map(|l| l.trim_end().to_owned())
}

fn format_expected(labels: &[&'static str]) -> String {
    match labels {
        [] => String::new(),
        [one] => (*one).to_owned(),
        [a, b] => format!("{a} or {b}"),
        [init @ .., last] => {
            let mut s = String::new();
            for item in init {
                s.push_str(item);
                s.push_str(", ");
            }
            s.push_str("or ");
            s.push_str(last);
            s
        }
    }
}

fn describe_token(kind: &TokenKind) -> String {
    match kind {
        TokenKind::Keyword(kw) => format!("keyword `{}`", kw.as_str()),
        TokenKind::UpperIdent(s) => format!("`{s}`"),
        TokenKind::LowerIdent(s) => format!("`{s}`"),
        TokenKind::AmpUpperIdent(s) | TokenKind::AmpLowerIdent(s) => format!("field `{s}`"),
        TokenKind::Number(n) => format!("number `{n}`"),
        TokenKind::RealNumber(r) => format!("real `{r}`"),
        TokenKind::BString(b) => format!("bit string `'{b}'B`"),
        TokenKind::HString(h) => format!("hex string `'{h}'H`"),
        TokenKind::CString(c) => format!("string \"{c}\""),
        TokenKind::Assign => "`::=`".to_owned(),
        TokenKind::Range => "`..`".to_owned(),
        TokenKind::Ellipsis => "`...`".to_owned(),
        TokenKind::LBrace => "`{`".to_owned(),
        TokenKind::RBrace => "`}`".to_owned(),
        TokenKind::LParen => "`(`".to_owned(),
        TokenKind::RParen => "`)`".to_owned(),
        TokenKind::LBracket => "`[`".to_owned(),
        TokenKind::RBracket => "`]`".to_owned(),
        TokenKind::LAngle => "`<`".to_owned(),
        TokenKind::RAngle => "`>`".to_owned(),
        TokenKind::Comma => "`,`".to_owned(),
        TokenKind::Dot => "`.`".to_owned(),
        TokenKind::Colon => "`:`".to_owned(),
        TokenKind::Semicolon => "`;`".to_owned(),
        TokenKind::Minus => "`-`".to_owned(),
        TokenKind::Pipe => "`|`".to_owned(),
        TokenKind::Caret => "`^`".to_owned(),
        TokenKind::At => "`@`".to_owned(),
        TokenKind::Bang => "`!`".to_owned(),
        TokenKind::Slash => "`/`".to_owned(),
        TokenKind::Equals => "`=`".to_owned(),
    }
}

/// Lexes and parses a single ASN.1 module from `source`.
pub fn parse_module(source: &str) -> Result<ModuleDef, ParseError> {
    parse_module_with_name(None, source)
}

/// Lexes and parses a single ASN.1 module, attaching `filename` to diagnostics.
pub fn parse_module_named(filename: &str, source: &str) -> Result<ModuleDef, ParseError> {
    parse_module_with_name(Some(filename.to_owned()), source)
}

fn parse_module_with_name(file: Option<String>, source: &str) -> Result<ModuleDef, ParseError> {
    let tokens = lex(source).map_err(|e| ParseError::from_lex(file.clone(), source, e))?;
    let eof = ByteSpan::empty(source.len() as u32);
    let mut cursor = TokenCursor::new(&tokens, eof);
    let module_def = match module::parse_module_def(&mut cursor) {
        Ok(m) => m,
        Err(err) => {
            let best = cursor.into_best_error(err);
            return Err(ParseError::from_peg(file, source, &tokens, best));
        }
    };
    if !cursor.is_eof() {
        let err = cursor.fatal("unexpected trailing tokens after `END`");
        return Err(ParseError::from_peg(file, source, &tokens, err));
    }
    Ok(module_def)
}

/// Lexes and parses a collection of `(filename, source)` ASN.1 files into [`ModuleDef`]s.
///
/// Each source file may contain one or more consecutive `ModuleDefinition` blocks.
pub fn parse_modules(sources: &[(&str, &str)]) -> Result<Vec<ModuleDef>, ParseError> {
    let mut out = Vec::with_capacity(sources.len());
    for &(filename, source) in sources {
        let tokens = lex(source)
            .map_err(|e| ParseError::from_lex(Some(filename.to_owned()), source, e))?;
        let eof = ByteSpan::empty(source.len() as u32);
        let mut cursor = TokenCursor::new(&tokens, eof);
        if cursor.is_eof() {
            let err = cursor.fatal("empty ASN.1 source file (expected module definition)");
            return Err(ParseError::from_peg(
                Some(filename.to_owned()),
                source,
                &tokens,
                err,
            ));
        }
        while !cursor.is_eof() {
            match module::parse_module_def(&mut cursor) {
                Ok(m) => out.push(m),
                Err(err) => {
                    let best = cursor.into_best_error(err);
                    return Err(ParseError::from_peg(
                        Some(filename.to_owned()),
                        source,
                        &tokens,
                        best,
                    ));
                }
            }
        }
    }
    Ok(out)
}

// ============================================================================
// Shared Low-Level Token Helpers
// ============================================================================

#[inline]
pub(crate) fn peek_kw(c: &Cursor<'_>, kw: Keyword) -> bool {
    matches!(c.peek(), Some(t) if t.kind == TokenKind::Keyword(kw))
}

#[inline]
pub(crate) fn peek_kind(c: &Cursor<'_>, kind: &TokenKind) -> bool {
    matches!(c.peek(), Some(t) if &t.kind == kind)
}

#[inline]
pub(crate) fn eat_kw(c: &mut Cursor<'_>, kw: Keyword) -> PegResult<ByteSpan> {
    match c.peek() {
        Some(t) if t.kind == TokenKind::Keyword(kw) => {
            let span = t.span;
            c.advance();
            Ok(span)
        }
        _ => Err(c.expect_label(kw.as_str())),
    }
}

#[inline]
pub(crate) fn eat_punct(
    c: &mut Cursor<'_>,
    expected: TokenKind,
    label: &'static str,
) -> PegResult<ByteSpan> {
    match c.peek() {
        Some(t) if t.kind == expected => {
            let span = t.span;
            c.advance();
            Ok(span)
        }
        _ => Err(c.expect_label(label)),
    }
}

#[inline]
pub(crate) fn eat_assign(c: &mut Cursor<'_>) -> PegResult<ByteSpan> {
    eat_punct(c, TokenKind::Assign, "`::=`")
}

#[inline]
pub(crate) fn eat_lbrace(c: &mut Cursor<'_>) -> PegResult<ByteSpan> {
    eat_punct(c, TokenKind::LBrace, "`{`")
}

#[inline]
pub(crate) fn eat_rbrace(c: &mut Cursor<'_>) -> PegResult<ByteSpan> {
    eat_punct(c, TokenKind::RBrace, "`}`")
}

#[inline]
pub(crate) fn eat_lparen(c: &mut Cursor<'_>) -> PegResult<ByteSpan> {
    eat_punct(c, TokenKind::LParen, "`(`")
}

#[inline]
pub(crate) fn eat_rparen(c: &mut Cursor<'_>) -> PegResult<ByteSpan> {
    eat_punct(c, TokenKind::RParen, "`)`")
}

#[inline]
pub(crate) fn eat_lbracket(c: &mut Cursor<'_>) -> PegResult<ByteSpan> {
    eat_punct(c, TokenKind::LBracket, "`[`")
}

#[inline]
pub(crate) fn eat_rbracket(c: &mut Cursor<'_>) -> PegResult<ByteSpan> {
    eat_punct(c, TokenKind::RBracket, "`]`")
}

#[inline]
pub(crate) fn eat_comma(c: &mut Cursor<'_>) -> PegResult<ByteSpan> {
    eat_punct(c, TokenKind::Comma, "`,`")
}

#[inline]
pub(crate) fn eat_dot(c: &mut Cursor<'_>) -> PegResult<ByteSpan> {
    eat_punct(c, TokenKind::Dot, "`.`")
}

#[inline]
pub(crate) fn eat_colon(c: &mut Cursor<'_>) -> PegResult<ByteSpan> {
    eat_punct(c, TokenKind::Colon, "`:`")
}

#[inline]
pub(crate) fn eat_semicolon(c: &mut Cursor<'_>) -> PegResult<ByteSpan> {
    eat_punct(c, TokenKind::Semicolon, "`;`")
}

#[inline]
pub(crate) fn eat_range(c: &mut Cursor<'_>) -> PegResult<ByteSpan> {
    eat_punct(c, TokenKind::Range, "`..`")
}

#[inline]
pub(crate) fn eat_ellipsis(c: &mut Cursor<'_>) -> PegResult<ByteSpan> {
    eat_punct(c, TokenKind::Ellipsis, "`...`")
}

#[inline]
pub(crate) fn eat_langle(c: &mut Cursor<'_>) -> PegResult<ByteSpan> {
    eat_punct(c, TokenKind::LAngle, "`<`")
}

#[inline]
pub(crate) fn eat_at(c: &mut Cursor<'_>) -> PegResult<ByteSpan> {
    eat_punct(c, TokenKind::At, "`@`")
}

#[inline]
pub(crate) fn eat_bang(c: &mut Cursor<'_>) -> PegResult<ByteSpan> {
    eat_punct(c, TokenKind::Bang, "`!`")
}

/// Adjusts a [`PegError`]'s `token_pos` produced on a sub-cursor over `raw.tokens` back into
/// module-stream token coordinates so `ParseError::from_peg` prints the exact offending token.
#[inline]
pub(crate) fn offset_sub_error(mut err: PegError, raw: &RawTokenSlice) -> PegError {
    err.token_pos += raw.token_span.start as usize + 1;
    err
}

/// Returns `true` if the next two tokens are adjacent `[` `[` with no intervening whitespace
/// (`[[`, X.680 §12.23).
#[inline]
pub(crate) fn peek_double_lbracket(c: &Cursor<'_>) -> bool {
    matches!(
        (c.peek(), c.peek_n(1)),
        (
            Some(Token {
                kind: TokenKind::LBracket,
                span: s1
            }),
            Some(Token {
                kind: TokenKind::LBracket,
                span: s2
            }),
        ) if s1.end == s2.start
    )
}

/// Consumes adjacent `[[` (`ExtensionAdditionGroup` open, X.680 §12.23).
pub(crate) fn eat_double_lbracket(c: &mut Cursor<'_>) -> PegResult<ByteSpan> {
    if peek_double_lbracket(c) {
        let s1 = c.advance().unwrap().span;
        let s2 = c.advance().unwrap().span;
        Ok(s1.merge(s2))
    } else {
        Err(c.expect_label("`[[`"))
    }
}

/// Consumes adjacent `]]` (`ExtensionAdditionGroup` close, X.680 §12.24).
pub(crate) fn eat_double_rbracket(c: &mut Cursor<'_>) -> PegResult<ByteSpan> {
    let is_adj = matches!(
        (c.peek(), c.peek_n(1)),
        (
            Some(Token {
                kind: TokenKind::RBracket,
                span: s1
            }),
            Some(Token {
                kind: TokenKind::RBracket,
                span: s2
            }),
        ) if s1.end == s2.start
    );
    if is_adj {
        let s1 = c.advance().unwrap().span;
        let s2 = c.advance().unwrap().span;
        Ok(s1.merge(s2))
    } else {
        Err(c.expect_label("`]]`"))
    }
}

/// Consumes an `UpperIdent` token.
pub(crate) fn eat_upper_ident(c: &mut Cursor<'_>) -> PegResult<(String, ByteSpan)> {
    match c.peek() {
        Some(Token {
            kind: TokenKind::UpperIdent(s),
            span,
        }) => {
            let out = (s.clone(), *span);
            c.advance();
            Ok(out)
        }
        _ => Err(c.expect_label("upper-case reference")),
    }
}

/// Consumes a `LowerIdent` token.
pub(crate) fn eat_lower_ident(c: &mut Cursor<'_>) -> PegResult<(String, ByteSpan)> {
    match c.peek() {
        Some(Token {
            kind: TokenKind::LowerIdent(s),
            span,
        }) => {
            let out = (s.clone(), *span);
            c.advance();
            Ok(out)
        }
        _ => Err(c.expect_label("lower-case identifier")),
    }
}

/// Consumes either `UpperIdent` or `LowerIdent`.
pub(crate) fn eat_any_ident(c: &mut Cursor<'_>) -> PegResult<(String, ByteSpan)> {
    match c.peek() {
        Some(Token {
            kind: TokenKind::UpperIdent(s) | TokenKind::LowerIdent(s),
            span,
        }) => {
            let out = (s.clone(), *span);
            c.advance();
            Ok(out)
        }
        _ => Err(c.expect_label("identifier")),
    }
}

/// Consumes an `&UpperIdent` or `&LowerIdent` token, returning `(name, is_upper, span)`.
pub(crate) fn eat_amp_ident(c: &mut Cursor<'_>) -> PegResult<(String, bool, ByteSpan)> {
    match c.peek() {
        Some(Token {
            kind: TokenKind::AmpUpperIdent(s),
            span,
        }) => {
            let out = (s.clone(), true, *span);
            c.advance();
            Ok(out)
        }
        Some(Token {
            kind: TokenKind::AmpLowerIdent(s),
            span,
        }) => {
            let out = (s.clone(), false, *span);
            c.advance();
            Ok(out)
        }
        _ => Err(c.expect_label("CLASS field reference (&field)")),
    }
}

/// Consumes an unsigned decimal `Number` token.
pub(crate) fn eat_number(c: &mut Cursor<'_>) -> PegResult<(IntLiteral, ByteSpan)> {
    match c.peek() {
        Some(Token {
            kind: TokenKind::Number(digits),
            span,
        }) => {
            let lit = IntLiteral::from_signed_digits(false, digits);
            let sp = *span;
            c.advance();
            Ok((lit, sp))
        }
        _ => Err(c.expect_label("integer literal")),
    }
}

/// Consumes a signed integer literal (`["-"] Number`, X.680 §19.1).
pub(crate) fn eat_signed_number(c: &mut Cursor<'_>) -> PegResult<(IntLiteral, ByteSpan)> {
    let start_pos = c.pos();
    let neg = if peek_kind(c, &TokenKind::Minus) {
        c.advance();
        true
    } else {
        false
    };
    match c.peek() {
        Some(Token {
            kind: TokenKind::Number(digits),
            ..
        }) => {
            let lit = IntLiteral::from_signed_digits(neg, digits);
            c.advance();
            Ok((lit, c.span_since(start_pos)))
        }
        _ => {
            if neg {
                Err(c.fatal("expected integer digits after `-`"))
            } else {
                Err(c.expect_label("signed integer literal"))
            }
        }
    }
}

/// Parses an upper-case `DefinedRef` (`UpperIdent` or `UpperIdent "." UpperIdent`).
pub(crate) fn parse_defined_upper_ref(c: &mut Cursor<'_>) -> PegResult<DefinedRef> {
    let (first, start_span) = eat_upper_ident(c)?;
    if matches!(
        (c.peek(), c.peek_n(1)),
        (
            Some(Token {
                kind: TokenKind::Dot,
                ..
            }),
            Some(Token {
                kind: TokenKind::UpperIdent(_),
                ..
            }),
        )
    ) {
        c.advance(); // '.'
        let (second, end_span) = eat_upper_ident(c)?;
        Ok(DefinedRef {
            module: Some(first),
            name: second,
            span: start_span.merge(end_span),
        })
    } else {
        Ok(DefinedRef {
            module: None,
            name: first,
            span: start_span,
        })
    }
}

/// Parses a lower-case `DefinedRef` (`LowerIdent` or `UpperIdent "." LowerIdent`).
pub(crate) fn parse_defined_lower_ref(c: &mut Cursor<'_>) -> PegResult<DefinedRef> {
    if matches!(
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
        let (module, start_span) = eat_upper_ident(c)?;
        c.advance(); // '.'
        let (name, end_span) = eat_lower_ident(c)?;
        return Ok(DefinedRef {
            module: Some(module),
            name,
            span: start_span.merge(end_span),
        });
    }
    let (name, span) = eat_lower_ident(c)?;
    Ok(DefinedRef {
        module: None,
        name,
        span,
    })
}

/// Parses either a lower-case or upper-case `DefinedRef` (`Symbol` or `Mod.Symbol`).
pub(crate) fn parse_defined_any_ref(c: &mut Cursor<'_>) -> PegResult<DefinedRef> {
    if matches!(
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
                kind: TokenKind::UpperIdent(_) | TokenKind::LowerIdent(_),
                ..
            }),
        )
    ) {
        let (module, start_span) = eat_upper_ident(c)?;
        c.advance(); // '.'
        let (name, end_span) = eat_any_ident(c)?;
        return Ok(DefinedRef {
            module: Some(module),
            name,
            span: start_span.merge(end_span),
        });
    }
    let (name, span) = eat_any_ident(c)?;
    Ok(DefinedRef {
        module: None,
        name,
        span,
    })
}

/// Parses a chain of one or more `.&field` suffixes (X.681 §9.4 `FieldName` suffix).
pub(crate) fn parse_dot_field_path(c: &mut Cursor<'_>) -> PegResult<Vec<String>> {
    let mut fields = Vec::new();
    while matches!(
        (c.peek(), c.peek_n(1)),
        (
            Some(Token {
                kind: TokenKind::Dot,
                ..
            }),
            Some(Token {
                kind: TokenKind::AmpUpperIdent(_) | TokenKind::AmpLowerIdent(_),
                ..
            }),
        )
    ) {
        c.advance(); // '.'
        let (name, _, _) = eat_amp_ident(c)?;
        fields.push(name);
    }
    if fields.is_empty() {
        Err(c.expect_label("`.&field`"))
    } else {
        Ok(fields)
    }
}

/// Captures a balanced `{ ... }` token slice using [`vasn_peg::recover_balanced`].
pub(crate) fn capture_balanced_braces(c: &mut Cursor<'_>) -> PegResult<RawTokenSlice> {
    let start_pos = c.pos();
    let token_span = recover_balanced(
        c,
        |t| t.kind == TokenKind::LBrace,
        |t| t.kind == TokenKind::RBrace,
    )?;
    let byte_span = c.span_since(start_pos);
    let interior_start = token_span.start as usize + 1;
    let interior_end = token_span.end as usize - 1;
    let tokens = c.tokens()[interior_start..interior_end].to_vec();
    Ok(RawTokenSlice {
        tokens,
        token_span,
        span: byte_span,
    })
}
