//! LL(1), cut, lookahead, and bounded-backtracking PEG combinators and macros.
//!
//! All combinators honor the `vasn-peg` soft-vs-fatal error contract:
//! - Soft errors (`err.is_fatal == false`) roll back the cursor to the combinator's checkpoint
//!   while preserving [`crate::FurthestError`].
//! - Fatal errors (`err.is_fatal == true`), introduced by [`cut`], [`delimited`], or
//!   [`TokenCursor::fatal`], propagate immediately without backtracking.

use crate::cursor::TokenCursor;
use crate::error::{PegError, PegResult};
use crate::span::{SpannedToken, TokenSpan};

/// Commits a parse branch by promoting any soft [`PegError`] into a fatal error (`is_fatal = true`).
///
/// Once a branch passes a `cut`, enclosing backtracking combinators (`peg_choice!`, [`opt`],
/// [`many0`], etc.) will stop trying alternatives and propagate the error immediately.
#[inline]
pub fn cut<T>(res: PegResult<T>) -> PegResult<T> {
    res.map_err(PegError::into_fatal)
}

/// Attempts `f` once (`e?`), returning `Ok(None)` on soft failure with full cursor rollback.
///
/// Fatal errors (`is_fatal == true`) are propagated immediately without rollback.
pub fn opt<'src, T, O, F>(cursor: &mut TokenCursor<'src, T>, mut f: F) -> PegResult<Option<O>>
where
    T: SpannedToken,
    F: FnMut(&mut TokenCursor<'src, T>) -> PegResult<O>,
{
    let cp = cursor.checkpoint();
    match f(cursor) {
        Ok(val) => Ok(Some(val)),
        Err(err) if err.is_fatal => {
            cursor.record_furthest(&err);
            Err(err)
        }
        Err(err) => {
            cursor.record_furthest(&err);
            cursor.rollback(cp);
            Ok(None)
        }
    }
}

/// Repeatedly applies `f` zero or more times (`e*`).
///
/// Stops cleanly on a soft failure (rolling back the failing iteration) or if an iteration
/// succeeds without advancing the cursor (zero-progress guard preventing infinite loops).
/// Fatal errors are propagated immediately.
pub fn many0<'src, T, O, F>(cursor: &mut TokenCursor<'src, T>, mut f: F) -> PegResult<Vec<O>>
where
    T: SpannedToken,
    F: FnMut(&mut TokenCursor<'src, T>) -> PegResult<O>,
{
    let mut items = Vec::new();
    loop {
        let cp = cursor.checkpoint();
        match f(cursor) {
            Ok(val) => {
                if cursor.pos() == cp.pos() {
                    break;
                }
                items.push(val);
            }
            Err(err) if err.is_fatal => {
                cursor.record_furthest(&err);
                return Err(err);
            }
            Err(err) => {
                cursor.record_furthest(&err);
                cursor.rollback(cp);
                break;
            }
        }
    }
    Ok(items)
}

/// Repeatedly applies `f` one or more times (`e+`).
///
/// Fails (rolling back on soft error) if the first invocation fails; subsequent iterations behave
/// identically to [`many0`] (including the zero-progress guard and fatal error propagation).
pub fn many1<'src, T, O, F>(cursor: &mut TokenCursor<'src, T>, mut f: F) -> PegResult<Vec<O>>
where
    T: SpannedToken,
    F: FnMut(&mut TokenCursor<'src, T>) -> PegResult<O>,
{
    let start = cursor.checkpoint();
    let first = match f(cursor) {
        Ok(val) => val,
        Err(err) => {
            cursor.record_furthest(&err);
            if !err.is_fatal {
                cursor.rollback(start);
            }
            return Err(err);
        }
    };
    let mut items = vec![first];
    if cursor.pos() == start.pos() {
        return Ok(items);
    }
    loop {
        let cp = cursor.checkpoint();
        match f(cursor) {
            Ok(val) => {
                if cursor.pos() == cp.pos() {
                    break;
                }
                items.push(val);
            }
            Err(err) if err.is_fatal => {
                cursor.record_furthest(&err);
                return Err(err);
            }
            Err(err) => {
                cursor.record_furthest(&err);
                cursor.rollback(cp);
                break;
            }
        }
    }
    Ok(items)
}

/// Parses zero or more occurrences of `item` separated by `sep`.
///
/// If `sep` matches but the following `item` fails **softly**, the cursor rolls back to before
/// `sep` (preserving ASN.1 constructs such as `elem1, elem2, ...` where `,` precedes an extension
/// marker). If `item` fails **fatally**, the fatal error propagates immediately.
pub fn separated0<'src, T, O, S, FI, FS>(
    cursor: &mut TokenCursor<'src, T>,
    mut item: FI,
    mut sep: FS,
) -> PegResult<Vec<O>>
where
    T: SpannedToken,
    FI: FnMut(&mut TokenCursor<'src, T>) -> PegResult<O>,
    FS: FnMut(&mut TokenCursor<'src, T>) -> PegResult<S>,
{
    let mut items = Vec::new();
    let first_cp = cursor.checkpoint();
    match item(cursor) {
        Ok(first) => {
            items.push(first);
            if cursor.pos() == first_cp.pos() {
                return Ok(items);
            }
        }
        Err(err) if err.is_fatal => {
            cursor.record_furthest(&err);
            return Err(err);
        }
        Err(err) => {
            cursor.record_furthest(&err);
            cursor.rollback(first_cp);
            return Ok(items);
        }
    }

    loop {
        let loop_cp = cursor.checkpoint();
        match sep(cursor) {
            Ok(_) => match item(cursor) {
                Ok(val) => {
                    if cursor.pos() == loop_cp.pos() {
                        break;
                    }
                    items.push(val);
                }
                Err(err) if err.is_fatal => {
                    cursor.record_furthest(&err);
                    return Err(err);
                }
                Err(err) => {
                    cursor.record_furthest(&err);
                    cursor.rollback(loop_cp);
                    break;
                }
            },
            Err(err) if err.is_fatal => {
                cursor.record_furthest(&err);
                return Err(err);
            }
            Err(err) => {
                cursor.record_furthest(&err);
                cursor.rollback(loop_cp);
                break;
            }
        }
    }

    Ok(items)
}

/// Parses one or more occurrences of `item` separated by `sep`.
///
/// Fails (rolling back on soft error) if the first `item` does not match; subsequent `sep item`
/// pairs follow the same rollback and fatal-propagation semantics as [`separated0`].
pub fn separated1<'src, T, O, S, FI, FS>(
    cursor: &mut TokenCursor<'src, T>,
    mut item: FI,
    mut sep: FS,
) -> PegResult<Vec<O>>
where
    T: SpannedToken,
    FI: FnMut(&mut TokenCursor<'src, T>) -> PegResult<O>,
    FS: FnMut(&mut TokenCursor<'src, T>) -> PegResult<S>,
{
    let start = cursor.checkpoint();
    let first = match item(cursor) {
        Ok(val) => val,
        Err(err) => {
            cursor.record_furthest(&err);
            if !err.is_fatal {
                cursor.rollback(start);
            }
            return Err(err);
        }
    };
    let mut items = vec![first];
    if cursor.pos() == start.pos() {
        return Ok(items);
    }

    loop {
        let loop_cp = cursor.checkpoint();
        match sep(cursor) {
            Ok(_) => match item(cursor) {
                Ok(val) => {
                    if cursor.pos() == loop_cp.pos() {
                        break;
                    }
                    items.push(val);
                }
                Err(err) if err.is_fatal => {
                    cursor.record_furthest(&err);
                    return Err(err);
                }
                Err(err) => {
                    cursor.record_furthest(&err);
                    cursor.rollback(loop_cp);
                    break;
                }
            },
            Err(err) if err.is_fatal => {
                cursor.record_furthest(&err);
                return Err(err);
            }
            Err(err) => {
                cursor.record_furthest(&err);
                cursor.rollback(loop_cp);
                break;
            }
        }
    }

    Ok(items)
}

/// Parses `open`, `body`, and `close`, automatically committing via [`cut`] once `open` matches.
///
/// - If `open` fails softly, the cursor is rolled back and the soft error is returned.
/// - Once `open` succeeds, any failure in `body` or `close` is promoted to a fatal error.
pub fn delimited<'src, T, O, Open, Close, FOpen, FBody, FClose>(
    cursor: &mut TokenCursor<'src, T>,
    mut open: FOpen,
    mut body: FBody,
    mut close: FClose,
) -> PegResult<O>
where
    T: SpannedToken,
    FOpen: FnMut(&mut TokenCursor<'src, T>) -> PegResult<Open>,
    FBody: FnMut(&mut TokenCursor<'src, T>) -> PegResult<O>,
    FClose: FnMut(&mut TokenCursor<'src, T>) -> PegResult<Close>,
{
    let start = cursor.checkpoint();
    if let Err(err) = open(cursor) {
        cursor.record_furthest(&err);
        if !err.is_fatal {
            cursor.rollback(start);
        }
        return Err(err);
    }

    let val = match cut(body(cursor)) {
        Ok(val) => val,
        Err(err) => {
            cursor.record_furthest(&err);
            return Err(err);
        }
    };

    if let Err(err) = cut(close(cursor)) {
        cursor.record_furthest(&err);
        return Err(err);
    }

    Ok(val)
}

/// PEG positive lookahead (`&e`): runs `f` and unconditionally restores the cursor position.
///
/// Returns `Ok(val)` if `f` matched, or `Err(err)` if `f` failed.
pub fn lookahead<'src, T, O, F>(cursor: &mut TokenCursor<'src, T>, mut f: F) -> PegResult<O>
where
    T: SpannedToken,
    F: FnMut(&mut TokenCursor<'src, T>) -> PegResult<O>,
{
    let cp = cursor.checkpoint();
    let res = f(cursor);
    cursor.rollback(cp);
    res
}

/// PEG negative lookahead (`!e`): succeeds with `Ok(())` iff `f` fails, unconditionally restoring
/// the cursor position.
///
/// Diagnostic updates inside `f` are suppressed so expected failures do not pollute
/// [`TokenCursor::furthest`].
pub fn not_followed_by<'src, T, O, F>(cursor: &mut TokenCursor<'src, T>, mut f: F) -> PegResult<()>
where
    T: SpannedToken,
    F: FnMut(&mut TokenCursor<'src, T>) -> PegResult<O>,
{
    let cp = cursor.checkpoint();
    let matched = cursor.with_suppressed_furthest(|c| f(c).is_ok());
    cursor.rollback(cp);
    if matched {
        Err(cursor.expect_label("negative lookahead"))
    } else {
        Ok(())
    }
}

/// Captures a balanced delimiter-enclosed token span (e.g. `{ ... }` for Phase 1 X.681
/// `WITH SYNTAX` raw object capture per X.681 §10.4 Note).
///
/// - If the current token does not satisfy `is_open`, returns a soft error without advancing.
/// - Once the opening delimiter matches, consumes nested delimiters until nesting depth returns to
///   zero and returns the inclusive [`TokenSpan`] covering both outer delimiters
///   (interior tokens live at `(span.start + 1)..(span.end - 1)`).
/// - If EOF is reached before the matching closing delimiter, returns a committed **fatal** error.
pub fn recover_balanced<'src, T, FOpen, FClose>(
    cursor: &mut TokenCursor<'src, T>,
    mut is_open: FOpen,
    mut is_close: FClose,
) -> PegResult<TokenSpan>
where
    T: SpannedToken,
    FOpen: FnMut(&T) -> bool,
    FClose: FnMut(&T) -> bool,
{
    let Some(first) = cursor.peek() else {
        return Err(cursor.expect_label("opening delimiter"));
    };
    if !is_open(first) {
        return Err(cursor.expect_label("opening delimiter"));
    }

    let start = cursor.pos();
    cursor.advance();
    let mut depth: usize = 1;

    while depth > 0 {
        match cursor.advance() {
            Some(tok) => {
                if is_open(tok) {
                    depth += 1;
                } else if is_close(tok) {
                    depth -= 1;
                }
            }
            None => {
                return Err(cursor.fatal("unclosed balanced delimiter before end of input"));
            }
        }
    }

    Ok(cursor.token_span_since(start))
}

/// Ordered PEG choice (`e1 / e2 / ... / en`).
///
/// Tries each alternative callable in order against `$cursor`:
/// - Returns immediately on the first `Ok(val)`.
/// - Stops immediately and propagates any **fatal** error (`err.is_fatal == true`) without trying
///   remaining alternatives.
/// - On a **soft** error (`err.is_fatal == false`), records it in [`TokenCursor::furthest`],
///   rolls back to the starting checkpoint, and tries the next alternative.
///
/// # Example
/// ```ignore
/// let val = peg_choice!(cursor, parse_a, parse_b, |c| parse_c(c))?;
/// ```
#[macro_export]
macro_rules! peg_choice {
    ($cursor:expr, $only:expr $(,)?) => {{
        let __vasn_peg_cursor = &mut *$cursor;
        let __vasn_peg_cp = __vasn_peg_cursor.checkpoint();
        let __vasn_peg_res: $crate::error::PegResult<_> = ($only)(__vasn_peg_cursor);
        match __vasn_peg_res {
            ::core::result::Result::Ok(val) => ::core::result::Result::Ok(val),
            ::core::result::Result::Err(err) => {
                __vasn_peg_cursor.record_furthest(&err);
                if !err.is_fatal {
                    __vasn_peg_cursor.rollback(__vasn_peg_cp);
                }
                ::core::result::Result::Err(err)
            }
        }
    }};
    ($cursor:expr, $first:expr, $($rest:expr),+ $(,)?) => {{
        let __vasn_peg_cursor = &mut *$cursor;
        let __vasn_peg_cp = __vasn_peg_cursor.checkpoint();
        '__vasn_peg_choice: {
            let __vasn_peg_first: $crate::error::PegResult<_> = ($first)(__vasn_peg_cursor);
            let mut __vasn_peg_last_err = match __vasn_peg_first {
                ::core::result::Result::Ok(val) => {
                    break '__vasn_peg_choice ::core::result::Result::Ok(val);
                }
                ::core::result::Result::Err(err) if err.is_fatal => {
                    __vasn_peg_cursor.record_furthest(&err);
                    break '__vasn_peg_choice ::core::result::Result::Err(err);
                }
                ::core::result::Result::Err(err) => {
                    __vasn_peg_cursor.record_furthest(&err);
                    __vasn_peg_cursor.rollback(__vasn_peg_cp);
                    err
                }
            };
            $(
                let __vasn_peg_next: $crate::error::PegResult<_> = ($rest)(__vasn_peg_cursor);
                __vasn_peg_last_err = match __vasn_peg_next {
                    ::core::result::Result::Ok(val) => {
                        break '__vasn_peg_choice ::core::result::Result::Ok(val);
                    }
                    ::core::result::Result::Err(err) if err.is_fatal => {
                        __vasn_peg_cursor.record_furthest(&err);
                        break '__vasn_peg_choice ::core::result::Result::Err(err);
                    }
                    ::core::result::Result::Err(err) => {
                        __vasn_peg_cursor.record_furthest(&err);
                        __vasn_peg_cursor.rollback(__vasn_peg_cp);
                        err
                    }
                };
            )+
            ::core::result::Result::Err(__vasn_peg_last_err)
        }
    }};
}

/// Ordered PEG sequence (`e1 e2 ... en`) with automatic rollback on soft failure.
///
/// Supports two ergonomic forms:
/// 1. **Tuple form**: `peg_seq!(cursor, p1, p2, p3)` -> `PegResult<(T1, T2, T3)>`
/// 2. **Builder form**: `peg_seq!(cursor, { a = p1; _ = p2; b = p3; } => MyNode { a, b })`
///
/// If any step fails softly, the cursor rolls back to the start of the sequence. If any step
/// fails fatally, the fatal error propagates immediately.
#[macro_export]
macro_rules! peg_seq {
    ($cursor:expr, { $($pat:pat = $step:expr;)+ } => $body:expr) => {{
        let __vasn_peg_cursor = &mut *$cursor;
        let __vasn_peg_cp = __vasn_peg_cursor.checkpoint();
        let __vasn_peg_res: $crate::error::PegResult<_> = (|| {
            $(
                let $pat = ($step)(__vasn_peg_cursor)?;
            )+
            ::core::result::Result::Ok($body)
        })();
        if let ::core::result::Result::Err(ref err) = __vasn_peg_res {
            __vasn_peg_cursor.record_furthest(err);
            if !err.is_fatal {
                __vasn_peg_cursor.rollback(__vasn_peg_cp);
            }
        }
        __vasn_peg_res
    }};
    ($cursor:expr, $($step:expr),+ $(,)?) => {{
        let __vasn_peg_cursor = &mut *$cursor;
        let __vasn_peg_cp = __vasn_peg_cursor.checkpoint();
        let __vasn_peg_res: $crate::error::PegResult<_> = (|| {
            ::core::result::Result::Ok((
                $(
                    ($step)(__vasn_peg_cursor)?,
                )+
            ))
        })();
        if let ::core::result::Result::Err(ref err) = __vasn_peg_res {
            __vasn_peg_cursor.record_furthest(err);
            if !err.is_fatal {
                __vasn_peg_cursor.rollback(__vasn_peg_cp);
            }
        }
        __vasn_peg_res
    }};
}
