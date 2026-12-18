//! Zero-dependency ITU-T X.680–X.683 ASN.1 lexer.
//!
//! Implements lexical rules from ITU-T X.680 §11–§12 and X.681 §7, including:
//! - All 91 X.680 (02/2021) §12.38 reserved words;
//! - Inline `-- ... --` comments that terminate at either `--` or newline (§12.6.2–§12.6.3);
//! - Nestable `/* ... /* ... */ ... */` block comments (§12.6.4);
//! - Individual `[` and `]` tokens so parsers can compose `[[` / `]]` by adjacency while keeping
//!   X.681 §10.5 Note 2 `WITH SYNTAX` optional groups unambiguous;
//! - Arbitrary-precision decimal `Number`, `RealNumber`, `BString`, `HString`, and multiline
//!   `CString` literals;
//! - X.681 `&TypeField` (`AmpUpperIdent`) and `&valueField` (`AmpLowerIdent`) lexical items.

use std::fmt;

use vasn_peg::{ByteSpan, SpannedToken};

/// Computes 1-based `(line, col)` for `byte_offset` within `source`.
pub fn line_col(source: &str, byte_offset: u32) -> (usize, usize) {
    let clamped = (byte_offset as usize).min(source.len());
    let mut line = 1usize;
    let mut col = 1usize;
    let bytes = source.as_bytes();
    let mut i = 0usize;
    while i < clamped {
        if bytes[i] == b'\n' {
            line += 1;
            col = 1;
            i += 1;
        } else if bytes[i] == b'\r' {
            line += 1;
            col = 1;
            if i + 1 < clamped && bytes[i + 1] == b'\n' {
                i += 2;
            } else {
                i += 1;
            }
        } else {
            // Advance by UTF-8 character width for accurate column display.
            let ch_len = source[i..].chars().next().map_or(1, char::len_utf8);
            col += 1;
            i += ch_len;
        }
    }
    (line, col)
}

/// Complete set of 91 ITU-T X.680 (02/2021) §12.38 reserved words.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[allow(missing_docs)]
pub enum Keyword {
    Absent,
    AbstractSyntax,
    All,
    Application,
    Automatic,
    Begin,
    Bit,
    BmpString,
    Boolean,
    By,
    Character,
    Choice,
    Class,
    Component,
    Components,
    Constrained,
    Containing,
    Date,
    DateTime,
    Default,
    Definitions,
    Duration,
    Embedded,
    Encoded,
    EncodingControl,
    End,
    Enumerated,
    Except,
    Explicit,
    Exports,
    Extensibility,
    External,
    False,
    From,
    GeneralizedTime,
    GeneralString,
    GraphicString,
    Ia5String,
    Identifier,
    Implicit,
    Implied,
    Imports,
    Includes,
    Instance,
    Instructions,
    Integer,
    Intersection,
    Iso646String,
    Max,
    Min,
    MinusInfinity,
    NotANumber,
    Null,
    NumericString,
    Object,
    ObjectDescriptor,
    Octet,
    Of,
    OidIri,
    Optional,
    Pattern,
    Pdv,
    PlusInfinity,
    Present,
    PrintableString,
    Private,
    Real,
    RelativeOid,
    RelativeOidIri,
    Sequence,
    Set,
    Settings,
    Size,
    String,
    Syntax,
    T61String,
    Tags,
    TeletexString,
    Time,
    TimeOfDay,
    True,
    TypeIdentifier,
    Union,
    Unique,
    Universal,
    UniversalString,
    UtcTime,
    Utf8String,
    VideotexString,
    VisibleString,
    With,
}

impl Keyword {
    /// Looks up an X.680 §12.38 reserved word by exact spelling.
    pub fn from_word(s: &str) -> Option<Self> {
        match s {
            "ABSENT" => Some(Self::Absent),
            "ABSTRACT-SYNTAX" => Some(Self::AbstractSyntax),
            "ALL" => Some(Self::All),
            "APPLICATION" => Some(Self::Application),
            "AUTOMATIC" => Some(Self::Automatic),
            "BEGIN" => Some(Self::Begin),
            "BIT" => Some(Self::Bit),
            "BMPString" => Some(Self::BmpString),
            "BOOLEAN" => Some(Self::Boolean),
            "BY" => Some(Self::By),
            "CHARACTER" => Some(Self::Character),
            "CHOICE" => Some(Self::Choice),
            "CLASS" => Some(Self::Class),
            "COMPONENT" => Some(Self::Component),
            "COMPONENTS" => Some(Self::Components),
            "CONSTRAINED" => Some(Self::Constrained),
            "CONTAINING" => Some(Self::Containing),
            "DATE" => Some(Self::Date),
            "DATE-TIME" => Some(Self::DateTime),
            "DEFAULT" => Some(Self::Default),
            "DEFINITIONS" => Some(Self::Definitions),
            "DURATION" => Some(Self::Duration),
            "EMBEDDED" => Some(Self::Embedded),
            "ENCODED" => Some(Self::Encoded),
            "ENCODING-CONTROL" => Some(Self::EncodingControl),
            "END" => Some(Self::End),
            "ENUMERATED" => Some(Self::Enumerated),
            "EXCEPT" => Some(Self::Except),
            "EXPLICIT" => Some(Self::Explicit),
            "EXPORTS" => Some(Self::Exports),
            "EXTENSIBILITY" => Some(Self::Extensibility),
            "EXTERNAL" => Some(Self::External),
            "FALSE" => Some(Self::False),
            "FROM" => Some(Self::From),
            "GeneralizedTime" => Some(Self::GeneralizedTime),
            "GeneralString" => Some(Self::GeneralString),
            "GraphicString" => Some(Self::GraphicString),
            "IA5String" => Some(Self::Ia5String),
            "IDENTIFIER" => Some(Self::Identifier),
            "IMPLICIT" => Some(Self::Implicit),
            "IMPLIED" => Some(Self::Implied),
            "IMPORTS" => Some(Self::Imports),
            "INCLUDES" => Some(Self::Includes),
            "INSTANCE" => Some(Self::Instance),
            "INSTRUCTIONS" => Some(Self::Instructions),
            "INTEGER" => Some(Self::Integer),
            "INTERSECTION" => Some(Self::Intersection),
            "ISO646String" => Some(Self::Iso646String),
            "MAX" => Some(Self::Max),
            "MIN" => Some(Self::Min),
            "MINUS-INFINITY" => Some(Self::MinusInfinity),
            "NOT-A-NUMBER" => Some(Self::NotANumber),
            "NULL" => Some(Self::Null),
            "NumericString" => Some(Self::NumericString),
            "OBJECT" => Some(Self::Object),
            "ObjectDescriptor" => Some(Self::ObjectDescriptor),
            "OCTET" => Some(Self::Octet),
            "OF" => Some(Self::Of),
            "OID-IRI" => Some(Self::OidIri),
            "OPTIONAL" => Some(Self::Optional),
            "PATTERN" => Some(Self::Pattern),
            "PDV" => Some(Self::Pdv),
            "PLUS-INFINITY" => Some(Self::PlusInfinity),
            "PRESENT" => Some(Self::Present),
            "PrintableString" => Some(Self::PrintableString),
            "PRIVATE" => Some(Self::Private),
            "REAL" => Some(Self::Real),
            "RELATIVE-OID" => Some(Self::RelativeOid),
            "RELATIVE-OID-IRI" => Some(Self::RelativeOidIri),
            "SEQUENCE" => Some(Self::Sequence),
            "SET" => Some(Self::Set),
            "SETTINGS" => Some(Self::Settings),
            "SIZE" => Some(Self::Size),
            "STRING" => Some(Self::String),
            "SYNTAX" => Some(Self::Syntax),
            "T61String" => Some(Self::T61String),
            "TAGS" => Some(Self::Tags),
            "TeletexString" => Some(Self::TeletexString),
            "TIME" => Some(Self::Time),
            "TIME-OF-DAY" => Some(Self::TimeOfDay),
            "TRUE" => Some(Self::True),
            "TYPE-IDENTIFIER" => Some(Self::TypeIdentifier),
            "UNION" => Some(Self::Union),
            "UNIQUE" => Some(Self::Unique),
            "UNIVERSAL" => Some(Self::Universal),
            "UniversalString" => Some(Self::UniversalString),
            "UTCTime" => Some(Self::UtcTime),
            "UTF8String" => Some(Self::Utf8String),
            "VideotexString" => Some(Self::VideotexString),
            "VisibleString" => Some(Self::VisibleString),
            "WITH" => Some(Self::With),
            _ => None,
        }
    }

    /// Returns the exact ASN.1 spelling of this reserved word.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Absent => "ABSENT",
            Self::AbstractSyntax => "ABSTRACT-SYNTAX",
            Self::All => "ALL",
            Self::Application => "APPLICATION",
            Self::Automatic => "AUTOMATIC",
            Self::Begin => "BEGIN",
            Self::Bit => "BIT",
            Self::BmpString => "BMPString",
            Self::Boolean => "BOOLEAN",
            Self::By => "BY",
            Self::Character => "CHARACTER",
            Self::Choice => "CHOICE",
            Self::Class => "CLASS",
            Self::Component => "COMPONENT",
            Self::Components => "COMPONENTS",
            Self::Constrained => "CONSTRAINED",
            Self::Containing => "CONTAINING",
            Self::Date => "DATE",
            Self::DateTime => "DATE-TIME",
            Self::Default => "DEFAULT",
            Self::Definitions => "DEFINITIONS",
            Self::Duration => "DURATION",
            Self::Embedded => "EMBEDDED",
            Self::Encoded => "ENCODED",
            Self::EncodingControl => "ENCODING-CONTROL",
            Self::End => "END",
            Self::Enumerated => "ENUMERATED",
            Self::Except => "EXCEPT",
            Self::Explicit => "EXPLICIT",
            Self::Exports => "EXPORTS",
            Self::Extensibility => "EXTENSIBILITY",
            Self::External => "EXTERNAL",
            Self::False => "FALSE",
            Self::From => "FROM",
            Self::GeneralizedTime => "GeneralizedTime",
            Self::GeneralString => "GeneralString",
            Self::GraphicString => "GraphicString",
            Self::Ia5String => "IA5String",
            Self::Identifier => "IDENTIFIER",
            Self::Implicit => "IMPLICIT",
            Self::Implied => "IMPLIED",
            Self::Imports => "IMPORTS",
            Self::Includes => "INCLUDES",
            Self::Instance => "INSTANCE",
            Self::Instructions => "INSTRUCTIONS",
            Self::Integer => "INTEGER",
            Self::Intersection => "INTERSECTION",
            Self::Iso646String => "ISO646String",
            Self::Max => "MAX",
            Self::Min => "MIN",
            Self::MinusInfinity => "MINUS-INFINITY",
            Self::NotANumber => "NOT-A-NUMBER",
            Self::Null => "NULL",
            Self::NumericString => "NumericString",
            Self::Object => "OBJECT",
            Self::ObjectDescriptor => "ObjectDescriptor",
            Self::Octet => "OCTET",
            Self::Of => "OF",
            Self::OidIri => "OID-IRI",
            Self::Optional => "OPTIONAL",
            Self::Pattern => "PATTERN",
            Self::Pdv => "PDV",
            Self::PlusInfinity => "PLUS-INFINITY",
            Self::Present => "PRESENT",
            Self::PrintableString => "PrintableString",
            Self::Private => "PRIVATE",
            Self::Real => "REAL",
            Self::RelativeOid => "RELATIVE-OID",
            Self::RelativeOidIri => "RELATIVE-OID-IRI",
            Self::Sequence => "SEQUENCE",
            Self::Set => "SET",
            Self::Settings => "SETTINGS",
            Self::Size => "SIZE",
            Self::String => "STRING",
            Self::Syntax => "SYNTAX",
            Self::T61String => "T61String",
            Self::Tags => "TAGS",
            Self::TeletexString => "TeletexString",
            Self::Time => "TIME",
            Self::TimeOfDay => "TIME-OF-DAY",
            Self::True => "TRUE",
            Self::TypeIdentifier => "TYPE-IDENTIFIER",
            Self::Union => "UNION",
            Self::Unique => "UNIQUE",
            Self::Universal => "UNIVERSAL",
            Self::UniversalString => "UniversalString",
            Self::UtcTime => "UTCTime",
            Self::Utf8String => "UTF8String",
            Self::VideotexString => "VideotexString",
            Self::VisibleString => "VisibleString",
            Self::With => "WITH",
        }
    }
}

/// Lexical token kinds emitted by [`lex`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TokenKind {
    /// One of the 91 X.680 §12.38 reserved words.
    Keyword(Keyword),
    /// Upper-case-initial identifier (`typereference`, `modulereference`, `objectclassreference`,
    /// `objectsetreference`, or X.681 `word`).
    UpperIdent(String),
    /// Lower-case-initial identifier (`identifier`, `valuereference`, `objectreference`).
    LowerIdent(String),
    /// X.681 `&`-prefixed upper-case field reference (includes leading `&`, e.g. `&Value`).
    AmpUpperIdent(String),
    /// X.681 `&`-prefixed lower-case field reference (includes leading `&`, e.g. `&id`).
    AmpLowerIdent(String),
    /// Decimal integer literal (`[0-9]+`, stored losslessly for arbitrary precision).
    Number(String),
    /// Real number literal (X.680 §12.9).
    RealNumber(String),
    /// Binary string literal (`'0101'B`, whitespace stripped, without delimiters).
    BString(String),
    /// Hexadecimal string literal (`'CAFE'H`, whitespace stripped, without delimiters).
    HString(String),
    /// Character string literal (`"..."`, unescaped per X.680 §12.14.1).
    CString(String),
    /// `::=` (X.680 §12.20).
    Assign,
    /// `..` (X.680 §12.21).
    Range,
    /// `...` (X.680 §12.22).
    Ellipsis,
    /// `{`
    LBrace,
    /// `}`
    RBrace,
    /// `(`
    LParen,
    /// `)`
    RParen,
    /// `[` (single bracket; adjacent `[[` is composed in the parser per X.681 §10.5 Note 2).
    LBracket,
    /// `]` (single bracket; adjacent `]]` is composed in the parser per X.681 §10.5 Note 2).
    RBracket,
    /// `<`
    LAngle,
    /// `>`
    RAngle,
    /// `,`
    Comma,
    /// `.`
    Dot,
    /// `:`
    Colon,
    /// `;`
    Semicolon,
    /// `-`
    Minus,
    /// `|`
    Pipe,
    /// `^`
    Caret,
    /// `@`
    At,
    /// `!`
    Bang,
    /// `/`
    Slash,
    /// `=`
    Equals,
}

/// A lexed ASN.1 token with its exact [`ByteSpan`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Token {
    /// Token kind and payload.
    pub kind: TokenKind,
    /// Source byte span `[start, end)`.
    pub span: ByteSpan,
}

impl Token {
    /// Creates a new token.
    #[inline]
    pub const fn new(kind: TokenKind, span: ByteSpan) -> Self {
        Self { kind, span }
    }

    /// Returns the textual spelling if this token is an [`TokenKind::UpperIdent`] or
    /// [`TokenKind::Keyword`], useful for X.681 `WITH SYNTAX` literals.
    #[inline]
    pub fn as_word_str(&self) -> Option<&str> {
        match &self.kind {
            TokenKind::UpperIdent(s) => Some(s.as_str()),
            TokenKind::Keyword(kw) => Some(kw.as_str()),
            _ => None,
        }
    }

    /// Returns `true` if this token is an [`TokenKind::UpperIdent`] with no lowercase ASCII
    /// letters (matching X.681 §7.1 `objectclassreference` or X.680 §12.25 `encodingreference`).
    #[inline]
    pub fn is_all_caps_ident(&self) -> bool {
        match &self.kind {
            TokenKind::UpperIdent(s) => !s.bytes().any(|b| b.is_ascii_lowercase()),
            _ => false,
        }
    }

    /// Returns `true` if this token matches an X.681 §7.9 `word` (only `A-Z` and `-`, no digits
    /// and no lowercase letters), whether lexed as [`TokenKind::UpperIdent`] or
    /// [`TokenKind::Keyword`].
    #[inline]
    pub fn is_syntax_word(&self) -> bool {
        let Some(s) = self.as_word_str() else {
            return false;
        };
        !s.is_empty()
            && s.bytes()
                .all(|b| b.is_ascii_uppercase() || b == b'-')
            && s.as_bytes()[0].is_ascii_uppercase()
            && !s.ends_with('-')
    }
}

impl SpannedToken for Token {
    #[inline]
    fn byte_span(&self) -> ByteSpan {
        self.span
    }
}

/// Specific category of lexical error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LexErrorKind {
    /// Unexpected character not belonging to ASN.1 basic notation.
    UnexpectedChar(char),
    /// Block comment `/* ... */` reached EOF without matching closing delimiter(s).
    UnterminatedBlockComment,
    /// Character string `"..."` reached EOF before closing `"`.
    UnterminatedCString,
    /// Bit/hex string `'...'B/H` reached EOF before closing `'`.
    UnterminatedBitOrHexString,
    /// Character after closing `'` in bit/hex string was neither `B` nor `H`.
    InvalidBitOrHexSuffix(Option<char>),
    /// Invalid character inside a `'...'B` bit string literal.
    InvalidBitStringChar(char),
    /// Invalid character inside a `'...'H` hexadecimal string literal.
    InvalidHexStringChar(char),
    /// `&` was not immediately followed by an ASCII letter.
    InvalidAmpersand,
}

/// Diagnostic error returned by [`lex`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LexError {
    /// Error category.
    pub kind: LexErrorKind,
    /// Source byte span of the offending lexical item.
    pub span: ByteSpan,
    /// 1-based line number in the source buffer.
    pub line: usize,
    /// 1-based column number in the source buffer.
    pub col: usize,
    /// Human-readable diagnostic message.
    pub message: String,
}

impl LexError {
    fn new(source: &str, kind: LexErrorKind, span: ByteSpan, message: impl Into<String>) -> Self {
        let (line, col) = line_col(source, span.start);
        Self {
            kind,
            span,
            line,
            col,
            message: message.into(),
        }
    }
}

impl fmt::Display for LexError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "lex error at {}:{}: {} (bytes {}..{})",
            self.line, self.col, self.message, self.span.start, self.span.end
        )
    }
}

impl std::error::Error for LexError {}

/// Checks if `bytes[pos..]` starts with an ASCII `-` or UTF-8 NON-BREAKING HYPHEN (`U+2011`),
/// returning its length in bytes (`1` or `3`).
#[inline]
fn match_hyphen(bytes: &[u8], pos: usize) -> Option<usize> {
    if pos >= bytes.len() {
        return None;
    }
    if bytes[pos] == b'-' {
        Some(1)
    } else if pos + 2 < bytes.len()
        && bytes[pos] == 0xE2
        && bytes[pos + 1] == 0x80
        && bytes[pos + 2] == 0x91
    {
        Some(3)
    } else {
        None
    }
}

/// Checks if `bytes[pos..]` starts with X.680 §12.1.6 whitespace (including UTF-8 NBSP `U+00A0`
/// and leading UTF-8 BOM `U+FEFF`), returning its length in bytes.
#[inline]
fn match_whitespace(bytes: &[u8], pos: usize) -> Option<usize> {
    if pos >= bytes.len() {
        return None;
    }
    match bytes[pos] {
        b' ' | b'\t' | b'\n' | b'\r' | 0x0B | 0x0C => Some(1),
        0xC2 if pos + 1 < bytes.len() && bytes[pos + 1] == 0xA0 => Some(2),
        0xEF if pos + 2 < bytes.len() && bytes[pos + 1] == 0xBB && bytes[pos + 2] == 0xBF => {
            Some(3)
        }
        _ => None,
    }
}

#[inline]
fn is_inline_ws(ch: char) -> bool {
    matches!(ch, ' ' | '\t' | '\u{00A0}')
}

#[inline]
fn is_newline_byte(b: u8) -> bool {
    matches!(b, b'\n' | b'\r' | 0x0B | 0x0C)
}

/// Scans the remainder of an ASN.1 identifier starting right after the initial ASCII letter.
///
/// Honors X.680 §11.8 (hyphen equivalence) and §12.2–§12.3 (no trailing `-`, no `--`): a hyphen is
/// consumed only if immediately followed by an ASCII alphanumeric character.
fn scan_ident_tail(bytes: &[u8], mut i: usize, buf: &mut String) -> usize {
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_alphanumeric() {
            buf.push(b as char);
            i += 1;
        } else if let Some(hlen) = match_hyphen(bytes, i) {
            if i + hlen < bytes.len() && bytes[i + hlen].is_ascii_alphanumeric() {
                buf.push('-');
                i += hlen;
            } else {
                break;
            }
        } else {
            break;
        }
    }
    i
}

/// Lexes an ASN.1 source string into a flat sequence of spanned [`Token`]s.
pub fn lex(source: &str) -> Result<Vec<Token>, LexError> {
    let bytes = source.as_bytes();
    let len = bytes.len();
    let mut tokens = Vec::with_capacity(len / 5);
    let mut i = 0usize;

    while i < len {
        // 1. Whitespace (X.680 §12.1.6)
        if let Some(wlen) = match_whitespace(bytes, i) {
            i += wlen;
            continue;
        }

        let start = i;
        let b = bytes[i];

        // 2. Line / inline comment `-- ... --` or `-- ... <newline>` (X.680 §12.6.2–§12.6.3)
        if b == b'-' && i + 1 < len && bytes[i + 1] == b'-' {
            i += 2;
            while i < len {
                if bytes[i] == b'-' && i + 1 < len && bytes[i + 1] == b'-' {
                    i += 2;
                    break;
                }
                if is_newline_byte(bytes[i]) {
                    i += 1;
                    break;
                }
                i += 1;
            }
            continue;
        }

        // 3. Nestable block comment `/* ... /* ... */ ... */` (X.680 §12.6.4)
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            i += 2;
            let mut depth = 1usize;
            while depth > 0 {
                if i + 1 >= len {
                    return Err(LexError::new(
                        source,
                        LexErrorKind::UnterminatedBlockComment,
                        ByteSpan::new(start as u32, len as u32),
                        "unterminated nested block comment `/* ... */`",
                    ));
                }
                if bytes[i] == b'/' && bytes[i + 1] == b'*' {
                    depth += 1;
                    i += 2;
                } else if bytes[i] == b'*' && bytes[i + 1] == b'/' {
                    depth -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            continue;
        }

        // 4. Identifiers & Reserved Words (X.680 §12.2–§12.5, §12.38)
        if b.is_ascii_uppercase() {
            let mut ident = String::new();
            ident.push(b as char);
            i = scan_ident_tail(bytes, i + 1, &mut ident);
            let span = ByteSpan::new(start as u32, i as u32);
            let kind = match Keyword::from_word(&ident) {
                Some(kw) => TokenKind::Keyword(kw),
                None => TokenKind::UpperIdent(ident),
            };
            tokens.push(Token::new(kind, span));
            continue;
        }

        if b.is_ascii_lowercase() {
            let mut ident = String::new();
            ident.push(b as char);
            i = scan_ident_tail(bytes, i + 1, &mut ident);
            let span = ByteSpan::new(start as u32, i as u32);
            tokens.push(Token::new(TokenKind::LowerIdent(ident), span));
            continue;
        }

        // 5. X.681 `&`-prefixed field references (§7.4–§7.8)
        if b == b'&' {
            if i + 1 < len && bytes[i + 1].is_ascii_alphabetic() {
                let first = bytes[i + 1];
                let mut ident = String::new();
                ident.push('&');
                ident.push(first as char);
                i = scan_ident_tail(bytes, i + 2, &mut ident);
                let span = ByteSpan::new(start as u32, i as u32);
                let kind = if first.is_ascii_uppercase() {
                    TokenKind::AmpUpperIdent(ident)
                } else {
                    TokenKind::AmpLowerIdent(ident)
                };
                tokens.push(Token::new(kind, span));
                continue;
            }
            return Err(LexError::new(
                source,
                LexErrorKind::InvalidAmpersand,
                ByteSpan::new(start as u32, (start + 1) as u32),
                "`&` must be immediately followed by an ASCII letter in a CLASS field reference",
            ));
        }

        // 6. Decimal numbers & real numbers (X.680 §12.8–§12.9)
        if b.is_ascii_digit() {
            while i < len && bytes[i].is_ascii_digit() {
                i += 1;
            }
            let mut is_real = false;
            // Fractional part `.digits` — MUST NOT consume `..` range operator!
            if i < len
                && bytes[i] == b'.'
                && !(i + 1 < len && bytes[i + 1] == b'.')
                && (i + 1 < len && bytes[i + 1].is_ascii_digit())
            {
                is_real = true;
                i += 1; // '.'
                while i < len && bytes[i].is_ascii_digit() {
                    i += 1;
                }
            }
            // Optional exponent `[eE][+-]?[0-9]+`
            if i < len && matches!(bytes[i], b'e' | b'E') {
                let mut exp_i = i + 1;
                if exp_i < len && matches!(bytes[exp_i], b'+' | b'-') {
                    exp_i += 1;
                }
                if exp_i < len && bytes[exp_i].is_ascii_digit() {
                    is_real = true;
                    i = exp_i;
                    while i < len && bytes[i].is_ascii_digit() {
                        i += 1;
                    }
                }
            }
            let raw = source[start..i].to_owned();
            let span = ByteSpan::new(start as u32, i as u32);
            let kind = if is_real {
                TokenKind::RealNumber(raw)
            } else {
                TokenKind::Number(raw)
            };
            tokens.push(Token::new(kind, span));
            continue;
        }

        // 7. Binary `'...'B` and Hexadecimal `'...'H` strings (X.680 §12.10, §12.12)
        if b == b'\'' {
            i += 1;
            let mut body = String::new();
            let mut closed = false;
            while i < len {
                if bytes[i] == b'\'' {
                    i += 1;
                    closed = true;
                    break;
                }
                if let Some(wlen) = match_whitespace(bytes, i) {
                    i += wlen;
                    continue;
                }
                let ch = source[i..].chars().next().unwrap_or('\0');
                body.push(ch);
                i += ch.len_utf8();
            }
            if !closed {
                return Err(LexError::new(
                    source,
                    LexErrorKind::UnterminatedBitOrHexString,
                    ByteSpan::new(start as u32, len as u32),
                    "unterminated bit/hex string literal",
                ));
            }
            let suffix = source[i..].chars().next();
            match suffix {
                Some('B') => {
                    i += 1;
                    for ch in body.chars() {
                        if !matches!(ch, '0' | '1') {
                            return Err(LexError::new(
                                source,
                                LexErrorKind::InvalidBitStringChar(ch),
                                ByteSpan::new(start as u32, i as u32),
                                format!("invalid character '{ch}' inside bit string literal"),
                            ));
                        }
                    }
                    tokens.push(Token::new(
                        TokenKind::BString(body),
                        ByteSpan::new(start as u32, i as u32),
                    ));
                }
                Some('H') => {
                    i += 1;
                    for ch in body.chars() {
                        if !matches!(ch, '0'..='9' | 'A'..='F') {
                            return Err(LexError::new(
                                source,
                                LexErrorKind::InvalidHexStringChar(ch),
                                ByteSpan::new(start as u32, i as u32),
                                format!(
                                    "invalid character '{ch}' inside hex string literal (expected 0-9 or A-F)"
                                ),
                            ));
                        }
                    }
                    tokens.push(Token::new(
                        TokenKind::HString(body),
                        ByteSpan::new(start as u32, i as u32),
                    ));
                }
                other => {
                    return Err(LexError::new(
                        source,
                        LexErrorKind::InvalidBitOrHexSuffix(other),
                        ByteSpan::new(start as u32, i as u32),
                        "expected 'B' or 'H' suffix after closing quote of bit/hex string",
                    ));
                }
            }
            continue;
        }

        // 8. Character string `"..."` (X.680 §12.14)
        if b == b'"' {
            i += 1;
            let mut val = String::new();
            let mut closed = false;
            while i < len {
                let c = bytes[i];
                if c == b'"' {
                    if i + 1 < len && bytes[i + 1] == b'"' {
                        // Escaped quote `""` -> `"` (X.680 §12.14.1)
                        val.push('"');
                        i += 2;
                    } else {
                        i += 1;
                        closed = true;
                        break;
                    }
                } else if is_newline_byte(c) {
                    // X.680 §12.14.1: strip inline whitespace before and after newlines, and the
                    // newline itself.
                    while val.chars().last().is_some_and(is_inline_ws) {
                        val.pop();
                    }
                    while i < len {
                        if is_newline_byte(bytes[i]) {
                            i += 1;
                        } else if let Some(wlen) = match_whitespace(bytes, i) {
                            i += wlen;
                        } else {
                            break;
                        }
                    }
                } else {
                    let ch = source[i..].chars().next().unwrap_or('\0');
                    val.push(ch);
                    i += ch.len_utf8();
                }
            }
            if !closed {
                return Err(LexError::new(
                    source,
                    LexErrorKind::UnterminatedCString,
                    ByteSpan::new(start as u32, len as u32),
                    "unterminated character string literal",
                ));
            }
            tokens.push(Token::new(
                TokenKind::CString(val),
                ByteSpan::new(start as u32, i as u32),
            ));
            continue;
        }

        // 9. Multi-character & Single-character Punctuation (X.680 §12.20–§12.24, §12.37)
        if b == b':' {
            if i + 2 < len && bytes[i + 1] == b':' && bytes[i + 2] == b'=' {
                i += 3;
                tokens.push(Token::new(
                    TokenKind::Assign,
                    ByteSpan::new(start as u32, i as u32),
                ));
            } else {
                i += 1;
                tokens.push(Token::new(
                    TokenKind::Colon,
                    ByteSpan::new(start as u32, i as u32),
                ));
            }
            continue;
        }

        if b == b'.' {
            if i + 2 < len && bytes[i + 1] == b'.' && bytes[i + 2] == b'.' {
                i += 3;
                tokens.push(Token::new(
                    TokenKind::Ellipsis,
                    ByteSpan::new(start as u32, i as u32),
                ));
            } else if i + 1 < len && bytes[i + 1] == b'.' {
                i += 2;
                tokens.push(Token::new(
                    TokenKind::Range,
                    ByteSpan::new(start as u32, i as u32),
                ));
            } else {
                i += 1;
                tokens.push(Token::new(
                    TokenKind::Dot,
                    ByteSpan::new(start as u32, i as u32),
                ));
            }
            continue;
        }

        let single = match b {
            b'{' => Some(TokenKind::LBrace),
            b'}' => Some(TokenKind::RBrace),
            b'(' => Some(TokenKind::LParen),
            b')' => Some(TokenKind::RParen),
            b'[' => Some(TokenKind::LBracket),
            b']' => Some(TokenKind::RBracket),
            b'<' => Some(TokenKind::LAngle),
            b'>' => Some(TokenKind::RAngle),
            b',' => Some(TokenKind::Comma),
            b';' => Some(TokenKind::Semicolon),
            b'-' => Some(TokenKind::Minus),
            b'|' => Some(TokenKind::Pipe),
            b'^' => Some(TokenKind::Caret),
            b'@' => Some(TokenKind::At),
            b'!' => Some(TokenKind::Bang),
            b'/' => Some(TokenKind::Slash),
            b'=' => Some(TokenKind::Equals),
            _ => None,
        };

        if let Some(kind) = single {
            i += 1;
            tokens.push(Token::new(kind, ByteSpan::new(start as u32, i as u32)));
            continue;
        }

        // Non-breaking hyphen U+2011 standing alone -> Minus
        if let Some(hlen) = match_hyphen(bytes, i) {
            i += hlen;
            tokens.push(Token::new(
                TokenKind::Minus,
                ByteSpan::new(start as u32, i as u32),
            ));
            continue;
        }

        let ch = source[i..].chars().next().unwrap_or('\0');
        let ch_len = ch.len_utf8();
        return Err(LexError::new(
            source,
            LexErrorKind::UnexpectedChar(ch),
            ByteSpan::new(start as u32, (start + ch_len) as u32),
            format!("unexpected character '{ch}' (U+{:04X})", ch as u32),
        ));
    }

    Ok(tokens)
}
