//! PEG diagnostic errors, soft/fatal distinction, and furthest-error tracking.

use std::fmt;

use crate::span::ByteSpan;

/// Result alias returned by `vasn-peg` parsers and combinators.
pub type PegResult<T> = Result<T, PegError>;

/// Structured parse error produced by `vasn-peg`.
///
/// `vasn-peg` distinguishes between:
/// - **Soft (backtrackable) errors** (`is_fatal == false`): ordered choices and optional
///   combinators may roll back the cursor and try subsequent alternatives.
/// - **Fatal (committed / cut) errors** (`is_fatal == true`): once a production commits via
///   [`crate::cut`] or [`crate::delimited`], backtracking combinators MUST immediately propagate
///   this error instead of silently falling back to another alternative.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PegError {
    /// Source byte span of the offending token (or EOF span).
    pub span: ByteSpan,
    /// Token index in the active [`crate::TokenCursor`] where the error occurred.
    pub token_pos: usize,
    /// Deduplicated static labels describing what was expected at `token_pos`.
    pub expected: Vec<&'static str>,
    /// Optional free-form message (typically set on fatal errors or dynamic `WITH SYNTAX` literals).
    pub message: Option<String>,
    /// Whether this error is committed (`true`) or backtrackable (`false`).
    pub is_fatal: bool,
}

impl PegError {
    /// Creates a soft error expecting a single static grammar label.
    #[inline]
    pub fn expected(span: ByteSpan, token_pos: usize, label: &'static str) -> Self {
        Self {
            span,
            token_pos,
            expected: vec![label],
            message: None,
            is_fatal: false,
        }
    }

    /// Creates a soft error carrying a custom diagnostic message.
    #[inline]
    pub fn soft_message(span: ByteSpan, token_pos: usize, msg: impl Into<String>) -> Self {
        Self {
            span,
            token_pos,
            expected: Vec::new(),
            message: Some(msg.into()),
            is_fatal: false,
        }
    }

    /// Creates a committed fatal error carrying a custom diagnostic message.
    #[inline]
    pub fn fatal(span: ByteSpan, token_pos: usize, msg: impl Into<String>) -> Self {
        Self {
            span,
            token_pos,
            expected: Vec::new(),
            message: Some(msg.into()),
            is_fatal: true,
        }
    }

    /// Promotes this error to a committed fatal error (`is_fatal = true`).
    #[inline]
    pub fn into_fatal(mut self) -> Self {
        self.is_fatal = true;
        self
    }

    /// Attaches or replaces the custom diagnostic message on this error.
    #[inline]
    pub fn with_message(mut self, msg: impl Into<String>) -> Self {
        self.message = Some(msg.into());
        self
    }

    /// Adds an expected label if it is not already present.
    #[inline]
    pub fn push_expected(&mut self, label: &'static str) {
        if !self.expected.contains(&label) {
            self.expected.push(label);
        }
    }

    /// Merges all labels from `labels` into `self.expected`, preserving order and uniqueness.
    #[inline]
    pub fn merge_expected(&mut self, labels: &[&'static str]) {
        for &label in labels {
            self.push_expected(label);
        }
    }
}

impl fmt::Display for PegError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(msg) = &self.message {
            write!(f, "{msg}")?;
            if !self.expected.is_empty() {
                write!(f, " (expected ")?;
                write_expected_list(f, &self.expected)?;
                write!(f, ")")?;
            }
        } else if !self.expected.is_empty() {
            write!(f, "expected ")?;
            write_expected_list(f, &self.expected)?;
        } else {
            write!(f, "unexpected token")?;
        }
        write!(
            f,
            " at byte {}..{} (token #{})",
            self.span.start, self.span.end, self.token_pos
        )
    }
}

impl std::error::Error for PegError {}

fn write_expected_list(f: &mut fmt::Formatter<'_>, labels: &[&'static str]) -> fmt::Result {
    match labels {
        [] => Ok(()),
        [one] => write!(f, "{one}"),
        [first, second] => write!(f, "{first} or {second}"),
        [init @ .., last] => {
            for label in init {
                write!(f, "{label}, ")?;
            }
            write!(f, "or {last}")
        }
    }
}

/// Tracks the furthest token position reached across all soft backtracking attempts.
///
/// Stored inside [`crate::TokenCursor`] so that even when ordered choices roll back to an earlier
/// checkpoint, the parser preserves all expected labels at the deepest failure point.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FurthestError {
    /// Furthest token index where a parse failure was observed.
    pub token_pos: usize,
    /// Byte span at `token_pos`.
    pub span: ByteSpan,
    /// Deduplicated static labels expected at `token_pos`.
    pub expected: Vec<&'static str>,
    /// Optional message observed at `token_pos`.
    pub message: Option<String>,
}

impl FurthestError {
    /// Initializes a tracker with a single expected label at `token_pos`.
    #[inline]
    pub fn from_label(span: ByteSpan, token_pos: usize, label: &'static str) -> Self {
        Self {
            token_pos,
            span,
            expected: vec![label],
            message: None,
        }
    }

    /// Initializes a tracker from an existing [`PegError`].
    #[inline]
    pub fn from_error(err: &PegError) -> Self {
        Self {
            token_pos: err.token_pos,
            span: err.span,
            expected: err.expected.clone(),
            message: err.message.clone(),
        }
    }

    /// Records a single expected label at `token_pos`, advancing or merging as appropriate.
    pub fn record_label(&mut self, span: ByteSpan, token_pos: usize, label: &'static str) {
        if token_pos > self.token_pos {
            self.token_pos = token_pos;
            self.span = span;
            self.expected.clear();
            self.expected.push(label);
            self.message = None;
        } else if token_pos == self.token_pos && !self.expected.contains(&label) {
            self.expected.push(label);
        }
    }

    /// Records an error at `err.token_pos`, advancing or merging expected labels and message.
    pub fn record_error(&mut self, err: &PegError) {
        if err.token_pos > self.token_pos {
            self.token_pos = err.token_pos;
            self.span = err.span;
            self.expected.clear();
            self.expected.extend_from_slice(&err.expected);
            self.message.clone_from(&err.message);
        } else if err.token_pos == self.token_pos {
            for &label in &err.expected {
                if !self.expected.contains(&label) {
                    self.expected.push(label);
                }
            }
            if self.message.is_none() && err.message.is_some() {
                self.message.clone_from(&err.message);
            }
        }
    }

    /// Materializes this furthest-error record into a [`PegError`].
    #[inline]
    pub fn to_peg_error(&self, is_fatal: bool) -> PegError {
        PegError {
            span: self.span,
            token_pos: self.token_pos,
            expected: self.expected.clone(),
            message: self.message.clone(),
            is_fatal,
        }
    }
}
