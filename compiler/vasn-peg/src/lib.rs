//! `vasn-peg`: Zero-dependency custom LL(1) + cut/bounded-backtracking PEG parser engine.
//!
//! Designed specifically for ITU-T X.680–X.683 grammars and runtime compilation of X.681
//! `WITH SYNTAX` clauses without third-party parser generators (see `AGENTS.md §3.1`, `§7`).

pub mod combinators;
pub mod cursor;
pub mod error;
pub mod span;
pub mod syntax_vm;

pub use combinators::{
    cut, delimited, lookahead, many0, many1, not_followed_by, opt, recover_balanced, separated0,
    separated1,
};
pub use cursor::{Checkpoint, TokenCursor};
pub use error::{FurthestError, PegError, PegResult};
pub use span::{ByteSpan, FileId, SpannedToken, TokenSpan};
pub use syntax_vm::{
    FORBIDDEN_SYNTAX_WORDS, SyntaxCompileError, SyntaxNode, SyntaxProgram, SyntaxWord,
};

/// Identifier of the custom `vasn-peg` engine.
pub const ENGINE_NAME: &str = "vasn-peg";

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, Clone, PartialEq, Eq)]
    struct TestToken {
        text: String,
        span: ByteSpan,
    }

    impl SpannedToken for TestToken {
        fn byte_span(&self) -> ByteSpan {
            self.span
        }
    }

    /// Minimal whitespace + `{` / `}` / `,` tokenizer for unit tests.
    fn lex(input: &str) -> (Vec<TestToken>, ByteSpan) {
        let mut tokens = Vec::new();
        let bytes = input.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            let b = bytes[i];
            if b.is_ascii_whitespace() {
                i += 1;
                continue;
            }
            if matches!(b, b'{' | b'}' | b'[' | b']' | b'(' | b')' | b',') {
                tokens.push(TestToken {
                    text: (b as char).to_string(),
                    span: ByteSpan::new(i as u32, (i + 1) as u32),
                });
                i += 1;
                continue;
            }
            let start = i;
            while i < bytes.len()
                && !bytes[i].is_ascii_whitespace()
                && !matches!(bytes[i], b'{' | b'}' | b'[' | b']' | b'(' | b')' | b',')
            {
                i += 1;
            }
            tokens.push(TestToken {
                text: input[start..i].to_owned(),
                span: ByteSpan::new(start as u32, i as u32),
            });
        }
        let eof = ByteSpan::empty(input.len() as u32);
        (tokens, eof)
    }

    fn exact(
        expected: &'static str,
    ) -> impl FnMut(&mut TokenCursor<'_, TestToken>) -> PegResult<&'static str> {
        move |cursor| match cursor.peek() {
            Some(tok) if tok.text == expected => {
                cursor.advance();
                Ok(expected)
            }
            _ => Err(cursor.expect_label(expected)),
        }
    }

    fn ident(cursor: &mut TokenCursor<'_, TestToken>) -> PegResult<String> {
        match cursor.peek() {
            Some(tok)
                if !matches!(
                    tok.text.as_str(),
                    "{" | "}" | "[" | "]" | "(" | ")" | "," | "..."
                ) =>
            {
                let text = tok.text.clone();
                cursor.advance();
                Ok(text)
            }
            _ => Err(cursor.expect_label("identifier")),
        }
    }

    #[test]
    fn engine_name_is_defined() {
        assert_eq!(ENGINE_NAME, "vasn-peg");
    }

    #[test]
    fn span_helpers_work() {
        let _fid = FileId(7);
        let a = ByteSpan::new(2, 5);
        let b = ByteSpan::new(8, 12);
        assert_eq!(a.len(), 3);
        assert!(!a.is_empty());
        assert_eq!(a.merge(b), ByteSpan::new(2, 12));
        assert_eq!(a.to_range(), 2..5);
        assert!(ByteSpan::empty(10).is_empty());

        let ta = TokenSpan::new(1, 4);
        let tb = TokenSpan::new(4, 9);
        assert_eq!(ta.len(), 3);
        assert_eq!(ta.merge(tb), TokenSpan::new(1, 9));
        assert_eq!(ta.to_range(), 1..4);
    }

    #[test]
    fn ll1_fast_path_and_cursor_basics() {
        let (tokens, eof) = lex("SEQUENCE { a INTEGER , b BOOLEAN }");
        let mut cursor = TokenCursor::new(&tokens, eof);

        assert_eq!(cursor.pos(), 0);
        assert_eq!(cursor.len(), 8);
        assert!(!cursor.is_eof());
        assert_eq!(cursor.peek().unwrap().text, "SEQUENCE");
        assert_eq!(cursor.peek_n(1).unwrap().text, "{");
        assert_eq!(cursor.peek_n(7).unwrap().text, "}");
        assert!(cursor.peek_n(8).is_none());

        let kw = exact("SEQUENCE")(&mut cursor).unwrap();
        assert_eq!(kw, "SEQUENCE");

        let fields = delimited(
            &mut cursor,
            exact("{"),
            |c| {
                separated1(
                    c,
                    |c2| peg_seq!(c2, { name = ident; ty = ident; } => (name, ty)),
                    exact(","),
                )
            },
            exact("}"),
        )
        .unwrap();

        assert_eq!(
            fields,
            vec![
                ("a".to_owned(), "INTEGER".to_owned()),
                ("b".to_owned(), "BOOLEAN".to_owned()),
            ]
        );
        assert!(cursor.is_eof());
        assert_eq!(cursor.slice_from(0).len(), 8);
    }

    #[test]
    fn cut_propagates_fatal_error_without_backtracking() {
        let (tokens, eof) = lex("SEQUENCE { broken");
        let mut cursor = TokenCursor::new(&tokens, eof);

        let mut fallback_called = false;
        let res: PegResult<&str> = peg_choice!(
            &mut cursor,
            |c: &mut TokenCursor<'_, TestToken>| {
                exact("SEQUENCE")(c)?;
                // Commit after `SEQUENCE {` via `delimited` (which automatically cuts).
                let _ = delimited(c, exact("{"), exact("INTEGER"), exact("}"))?;
                Ok("sequence")
            },
            |c: &mut TokenCursor<'_, TestToken>| {
                fallback_called = true;
                exact("SEQUENCE")(c)
            }
        );

        let err = res.unwrap_err();
        assert!(err.is_fatal, "expected fatal error after cut/delimited");
        assert!(
            !fallback_called,
            "peg_choice! MUST NOT backtrack to later alternatives after fatal error"
        );
        assert_eq!(err.token_pos, 2);
        assert_eq!(err.expected, vec!["INTEGER"]);
    }

    #[test]
    fn opt_and_many0_propagate_fatal_errors() {
        let (tokens, eof) = lex("{ bad");
        let mut cursor = TokenCursor::new(&tokens, eof);

        let err = opt(&mut cursor, |c| delimited(c, exact("{"), exact("OK"), exact("}")))
            .unwrap_err();
        assert!(err.is_fatal);
        assert_eq!(err.token_pos, 1);

        let mut cursor2 = TokenCursor::new(&tokens, eof);
        let err2 = many0(&mut cursor2, |c| {
            delimited(c, exact("{"), exact("OK"), exact("}"))
        })
        .unwrap_err();
        assert!(err2.is_fatal);
        assert_eq!(err2.token_pos, 1);
    }

    #[test]
    fn furthest_error_tracks_deepest_failure_and_merges_labels() {
        let (tokens, eof) = lex("A B X");
        let mut cursor = TokenCursor::new(&tokens, eof);

        let res: PegResult<&str> = peg_choice!(
            &mut cursor,
            |c: &mut TokenCursor<'_, TestToken>| {
                exact("A")(c)?;
                exact("B")(c)?;
                exact("C")(c)
            },
            |c: &mut TokenCursor<'_, TestToken>| {
                exact("A")(c)?;
                exact("B")(c)?;
                exact("D")(c)
            },
            |c: &mut TokenCursor<'_, TestToken>| exact("Z")(c),
        );

        let raw_err = res.unwrap_err();
        // The last alternative failed at token 0 (`Z`), whereas earlier alternatives reached token 2 (`C` / `D`).
        assert_eq!(raw_err.token_pos, 0);
        assert!(!raw_err.is_fatal);

        let best = cursor.into_best_error(raw_err);
        assert_eq!(best.token_pos, 2);
        assert_eq!(best.span, tokens[2].span);
        assert_eq!(best.expected, vec!["C", "D"]);
        assert!(best.to_string().contains("expected C or D"));
    }

    #[test]
    fn positive_and_negative_lookahead_restore_cursor_and_protect_furthest() {
        let (tokens, eof) = lex("ALPHA BETA");
        let mut cursor = TokenCursor::new(&tokens, eof);

        // Positive lookahead succeeds without advancing cursor.
        let peeked = lookahead(&mut cursor, |c| {
            let a = exact("ALPHA")(c)?;
            let b = exact("BETA")(c)?;
            Ok((a.to_owned(), b.to_owned()))
        })
        .unwrap();
        assert_eq!(peeked, ("ALPHA".to_owned(), "BETA".to_owned()));
        assert_eq!(cursor.pos(), 0);

        // Negative lookahead succeeds when inner parser fails and MUST NOT pollute `furthest`.
        not_followed_by(&mut cursor, |c| {
            exact("ALPHA")(c)?;
            exact("GAMMA")(c)
        })
        .unwrap();
        assert_eq!(cursor.pos(), 0);
        assert!(
            cursor.furthest().is_none(),
            "suppressed negative lookahead failures must not pollute furthest error"
        );

        // Negative lookahead fails when inner parser succeeds, restoring cursor.
        let err = not_followed_by(&mut cursor, exact("ALPHA")).unwrap_err();
        assert!(!err.is_fatal);
        assert_eq!(cursor.pos(), 0);
    }

    #[test]
    fn many0_zero_progress_guard_and_separated_extension_rollback() {
        let (tokens, eof) = lex("a , b , ...");
        let mut cursor = TokenCursor::new(&tokens, eof);

        // Zero-progress parser inside `many0` must terminate immediately.
        let empty = many0(&mut cursor, |c| opt(c, exact("NEVER"))).unwrap();
        assert!(empty.is_empty());
        assert_eq!(cursor.pos(), 0);

        // `separated1` rolls back `,` when followed by ASN.1 extension marker `...`.
        let elems = separated1(&mut cursor, ident, exact(",")).unwrap();
        assert_eq!(elems, vec!["a".to_owned(), "b".to_owned()]);
        // Cursor is positioned right at `,` before `...`!
        assert_eq!(exact(",")(&mut cursor).unwrap(), ",");
        assert_eq!(exact("...")(&mut cursor).unwrap(), "...");
        assert!(cursor.is_eof());
    }

    #[test]
    fn peg_seq_tuple_builder_rollback_and_many1_separated0() {
        let (tokens, eof) = lex("X Y Z");
        let mut cursor = TokenCursor::new(&tokens, eof);

        // Soft failure in `peg_seq!` tuple form rolls back to start.
        let err = peg_seq!(&mut cursor, exact("X"), exact("Y"), exact("WRONG")).unwrap_err();
        assert!(!err.is_fatal);
        assert_eq!(cursor.pos(), 0);
        assert_eq!(cursor.furthest().unwrap().token_pos, 2);

        // Tuple form success.
        let tup = peg_seq!(&mut cursor, exact("X"), exact("Y"), exact("Z")).unwrap();
        assert_eq!(tup, ("X", "Y", "Z"));
        assert!(cursor.is_eof());

        // `separated0` on empty input succeeds with empty Vec.
        let empty = separated0(&mut cursor, ident, exact(",")).unwrap();
        assert!(empty.is_empty());

        // `many1` fails softly on empty input, succeeds on non-empty input.
        assert!(many1(&mut cursor, ident).is_err());
        let mut cursor2 = TokenCursor::new(&tokens, eof);
        let all = many1(&mut cursor2, ident).unwrap();
        assert_eq!(all, vec!["X".to_owned(), "Y".to_owned(), "Z".to_owned()]);

        // Fatal error inside `peg_seq!` builder form propagates without rollback.
        let mut cursor3 = TokenCursor::new(&tokens, eof);
        let fatal_err = peg_seq!(&mut cursor3, {
            _a = exact("X");
            _b = |c: &mut TokenCursor<'_, TestToken>| cut(exact("NOPE")(c));
        } => ())
        .unwrap_err();
        assert!(fatal_err.is_fatal);
        assert_eq!(fatal_err.token_pos, 1);
        assert_eq!(cursor3.pos(), 1);
    }

    #[test]
    fn recover_balanced_handles_nested_braces_and_unclosed_fatal() {
        let (tokens, eof) = lex("OBJ ::= { OUTER { INNER { LEAF } } TAIL } NEXT");
        let mut cursor = TokenCursor::new(&tokens, eof);

        assert_eq!(ident(&mut cursor).unwrap(), "OBJ");
        assert_eq!(exact("::=")(&mut cursor).unwrap(), "::=");

        let span = recover_balanced(
            &mut cursor,
            |t| t.text == "{",
            |t| t.text == "}",
        )
        .unwrap();
        assert_eq!(cursor.peek().unwrap().text, "NEXT");

        // Interior slice excludes outer `{` and `}`.
        let sub = cursor.sub_cursor((span.start as usize + 1)..(span.end as usize - 1));
        assert_eq!(sub.peek().unwrap().text, "OUTER");
        assert_eq!(sub.tokens().last().unwrap().text, "TAIL");
        assert_eq!(sub.len(), 8);

        // Unclosed `{` triggers fatal error.
        let (bad_tokens, bad_eof) = lex("{ A { B }");
        let mut bad_cursor = TokenCursor::new(&bad_tokens, bad_eof);
        let err = recover_balanced(&mut bad_cursor, |t| t.text == "{", |t| t.text == "}")
            .unwrap_err();
        assert!(err.is_fatal);
        assert!(err.to_string().contains("unclosed balanced delimiter"));
    }

    #[test]
    fn syntax_word_validation_enforces_x681_rules() {
        assert_eq!(SyntaxWord::parse(","), Ok(SyntaxWord::Comma));
        assert_eq!(
            SyntaxWord::parse("INITIATING"),
            Ok(SyntaxWord::Word("INITIATING".to_owned()))
        );
        assert_eq!(
            SyntaxWord::parse("PROCEDURE-CODE"),
            Ok(SyntaxWord::Word("PROCEDURE-CODE".to_owned()))
        );
        // Allowed ASN.1 reserved words per X.681 §10.6 Note:
        assert!(SyntaxWord::parse("WITH").is_ok());
        assert!(SyntaxWord::parse("BY").is_ok());
        assert!(SyntaxWord::parse("OPTIONAL").is_ok());
        assert!(SyntaxWord::parse("UNIQUE").is_ok());

        // Invalid X.681 §7.9 word forms:
        assert!(matches!(
            SyntaxWord::parse(""),
            Err(SyntaxCompileError::InvalidLiteral { .. })
        ));
        assert!(matches!(
            SyntaxWord::parse("lower"),
            Err(SyntaxCompileError::InvalidLiteral { .. })
        ));
        assert!(matches!(
            SyntaxWord::parse("S1AP"),
            Err(SyntaxCompileError::InvalidLiteral { .. })
        ));
        assert!(matches!(
            SyntaxWord::parse("BAD-"),
            Err(SyntaxCompileError::InvalidLiteral { .. })
        ));
        assert!(matches!(
            SyntaxWord::parse("BAD--WORD"),
            Err(SyntaxCompileError::InvalidLiteral { .. })
        ));

        // All 32 forbidden words per X.681 §10.6:
        assert_eq!(FORBIDDEN_SYNTAX_WORDS.len(), 32);
        for &w in FORBIDDEN_SYNTAX_WORDS {
            assert_eq!(
                SyntaxWord::parse(w),
                Err(SyntaxCompileError::ForbiddenLiteral {
                    literal: w.to_owned()
                })
            );
        }
    }

    #[test]
    fn syntax_program_compile_rejects_ambiguous_and_malformed_specs() {
        // Empty syntax
        assert_eq!(
            SyntaxProgram::compile(vec![]).unwrap_err(),
            SyntaxCompileError::EmptySyntax
        );

        // Duplicate field (X.681 §10.9)
        assert_eq!(
            SyntaxProgram::compile(vec![
                SyntaxNode::Literal("A".into()),
                SyntaxNode::Field {
                    field_name: "&id".into(),
                    field_idx: 0,
                },
                SyntaxNode::Literal("B".into()),
                SyntaxNode::Field {
                    field_name: "&id".into(),
                    field_idx: 0,
                },
            ])
            .unwrap_err(),
            SyntaxCompileError::DuplicateField {
                field_name: "&id".into(),
                field_idx: 0,
            }
        );

        // Empty optional group
        assert_eq!(
            SyntaxProgram::compile(vec![SyntaxNode::Optional(vec![])]).unwrap_err(),
            SyntaxCompileError::EmptyOptionalGroup
        );

        // Optional group without field (X.681 §10.12(a))
        assert_eq!(
            SyntaxProgram::compile(vec![SyntaxNode::Optional(vec![SyntaxNode::Literal(
                "ONLY".into()
            )])])
            .unwrap_err(),
            SyntaxCompileError::OptionalGroupWithoutField
        );

        // Two optional groups with identical leading literal (X.681 §10.10 / §10.12(c))
        assert_eq!(
            SyntaxProgram::compile(vec![
                SyntaxNode::Optional(vec![
                    SyntaxNode::Literal("DUP".into()),
                    SyntaxNode::Field {
                        field_name: "&a".into(),
                        field_idx: 0,
                    },
                ]),
                SyntaxNode::Optional(vec![
                    SyntaxNode::Literal("DUP".into()),
                    SyntaxNode::Field {
                        field_name: "&b".into(),
                        field_idx: 1,
                    },
                ]),
            ])
            .unwrap_err(),
            SyntaxCompileError::AmbiguousOptionalFirstToken {
                literal: "DUP".into(),
            }
        );

        // Optional group followed by same required literal (X.681 §10.12(c))
        assert_eq!(
            SyntaxProgram::compile(vec![
                SyntaxNode::Optional(vec![
                    SyntaxNode::Literal("CODE".into()),
                    SyntaxNode::Field {
                        field_name: "&a".into(),
                        field_idx: 0,
                    },
                ]),
                SyntaxNode::Literal("CODE".into()),
                SyntaxNode::Field {
                    field_name: "&b".into(),
                    field_idx: 1,
                },
            ])
            .unwrap_err(),
            SyntaxCompileError::AmbiguousOptionalFirstToken {
                literal: "CODE".into(),
            }
        );

        // Optional group starting with literal immediately followed by a Field (X.681 §10.12(c))
        assert_eq!(
            SyntaxProgram::compile(vec![
                SyntaxNode::Optional(vec![
                    SyntaxNode::Literal("OPT".into()),
                    SyntaxNode::Field {
                        field_name: "&a".into(),
                        field_idx: 0,
                    },
                ]),
                SyntaxNode::Field {
                    field_name: "&b".into(),
                    field_idx: 1,
                },
            ])
            .unwrap_err(),
            SyntaxCompileError::OptionalFollowedByField {
                field_name: "&b".into(),
            }
        );

        // Nested optional ambiguity: `[[A &a] [B &b]] B &c`
        assert_eq!(
            SyntaxProgram::compile(vec![
                SyntaxNode::Optional(vec![
                    SyntaxNode::Optional(vec![
                        SyntaxNode::Literal("A".into()),
                        SyntaxNode::Field {
                            field_name: "&a".into(),
                            field_idx: 0,
                        },
                    ]),
                    SyntaxNode::Optional(vec![
                        SyntaxNode::Literal("B".into()),
                        SyntaxNode::Field {
                            field_name: "&b".into(),
                            field_idx: 1,
                        },
                    ]),
                ]),
                SyntaxNode::Literal("B".into()),
                SyntaxNode::Field {
                    field_name: "&c".into(),
                    field_idx: 2,
                },
            ])
            .unwrap_err(),
            SyntaxCompileError::AmbiguousOptionalFirstToken {
                literal: "B".into(),
            }
        );
    }

    fn build_s1ap_protocol_ies_program() -> SyntaxProgram {
        SyntaxProgram::compile(vec![
            SyntaxNode::Literal("ID".into()),
            SyntaxNode::Field {
                field_name: "&id".into(),
                field_idx: 0,
            },
            SyntaxNode::Literal("CRITICALITY".into()),
            SyntaxNode::Field {
                field_name: "&criticality".into(),
                field_idx: 1,
            },
            SyntaxNode::Literal("TYPE".into()),
            SyntaxNode::Field {
                field_name: "&Value".into(),
                field_idx: 2,
            },
            SyntaxNode::Literal("PRESENCE".into()),
            SyntaxNode::Field {
                field_name: "&presence".into(),
                field_idx: 3,
            },
        ])
        .expect("S1AP-PROTOCOL-IES syntax must compile")
    }

    fn build_s1ap_elementary_procedure_program() -> SyntaxProgram {
        SyntaxProgram::compile(vec![
            SyntaxNode::Seq(vec![
                SyntaxNode::Literal("INITIATING".into()),
                SyntaxNode::Literal("MESSAGE".into()),
                SyntaxNode::Field {
                    field_name: "&InitiatingMessage".into(),
                    field_idx: 0,
                },
            ]),
            SyntaxNode::Optional(vec![
                SyntaxNode::Literal("SUCCESSFUL".into()),
                SyntaxNode::Literal("OUTCOME".into()),
                SyntaxNode::Field {
                    field_name: "&SuccessfulOutcome".into(),
                    field_idx: 1,
                },
            ]),
            SyntaxNode::Optional(vec![
                SyntaxNode::Literal("UNSUCCESSFUL".into()),
                SyntaxNode::Literal("OUTCOME".into()),
                SyntaxNode::Field {
                    field_name: "&UnsuccessfulOutcome".into(),
                    field_idx: 2,
                },
            ]),
            SyntaxNode::Literal("PROCEDURE".into()),
            SyntaxNode::Literal("CODE".into()),
            SyntaxNode::Field {
                field_name: "&procedureCode".into(),
                field_idx: 3,
            },
            SyntaxNode::Optional(vec![
                SyntaxNode::Literal("CRITICALITY".into()),
                SyntaxNode::Field {
                    field_name: "&criticality".into(),
                    field_idx: 4,
                },
            ]),
        ])
        .expect("S1AP-ELEMENTARY-PROCEDURE syntax must compile")
    }

    #[test]
    fn s1ap_protocol_ies_two_phase_capture_and_execute() {
        let prog = build_s1ap_protocol_ies_program();
        assert_eq!(prog.field_indices(), &[0, 1, 2, 3]);

        // Phase 1 captures balanced `{ ... }` slice.
        let src = "{ ID id-Global-ENB-ID CRITICALITY reject TYPE Global-ENB-ID PRESENCE mandatory }";
        let (tokens, eof) = lex(src);
        let mut outer = TokenCursor::new(&tokens, eof);
        let raw_span = recover_balanced(&mut outer, |t| t.text == "{", |t| t.text == "}").unwrap();
        assert!(outer.is_eof());

        // Phase 2 executes `SyntaxProgram` directly on bounded interior `sub_cursor`.
        let mut inner =
            outer.sub_cursor((raw_span.start as usize + 1)..(raw_span.end as usize - 1));
        let bindings = prog
            .execute(
                &mut inner,
                |tok, lit| tok.text == lit,
                |c, _field_idx| ident(c),
            )
            .unwrap();

        assert_eq!(
            bindings,
            vec![
                (0, "id-Global-ENB-ID".to_owned()),
                (1, "reject".to_owned()),
                (2, "Global-ENB-ID".to_owned()),
                (3, "mandatory".to_owned()),
            ]
        );
    }

    #[test]
    fn s1ap_elementary_procedure_all_present_and_optional_omitted() {
        let prog = build_s1ap_elementary_procedure_program();
        assert_eq!(prog.field_indices(), &[0, 1, 2, 3, 4]);

        // Case 1: All optional groups present (Class 1 procedure: s1Setup)
        let full_src = "{ INITIATING MESSAGE S1SetupRequest \
                          SUCCESSFUL OUTCOME S1SetupResponse \
                          UNSUCCESSFUL OUTCOME S1SetupFailure \
                          PROCEDURE CODE id-S1Setup \
                          CRITICALITY reject }";
        let (tokens, eof) = lex(full_src);
        let mut outer = TokenCursor::new(&tokens, eof);
        let span = recover_balanced(&mut outer, |t| t.text == "{", |t| t.text == "}").unwrap();
        let mut inner = outer.sub_cursor((span.start as usize + 1)..(span.end as usize - 1));
        let full_bindings = prog
            .execute(&mut inner, |tok, lit| tok.text == lit, |c, _| ident(c))
            .unwrap();
        assert_eq!(
            full_bindings,
            vec![
                (0, "S1SetupRequest".to_owned()),
                (1, "S1SetupResponse".to_owned()),
                (2, "S1SetupFailure".to_owned()),
                (3, "id-S1Setup".to_owned()),
                (4, "reject".to_owned()),
            ]
        );

        // Case 2: Both outcome optional groups omitted (Class 2 procedure: initialUEMessage)
        let class2_src = "{ INITIATING MESSAGE InitialUEMessage \
                            PROCEDURE CODE id-initialUEMessage \
                            CRITICALITY ignore }";
        let (tokens2, eof2) = lex(class2_src);
        let mut outer2 = TokenCursor::new(&tokens2, eof2);
        let span2 = recover_balanced(&mut outer2, |t| t.text == "{", |t| t.text == "}").unwrap();
        let mut inner2 = outer2.sub_cursor((span2.start as usize + 1)..(span2.end as usize - 1));
        let class2_bindings = prog
            .execute(&mut inner2, |tok, lit| tok.text == lit, |c, _| ident(c))
            .unwrap();
        assert_eq!(
            class2_bindings,
            vec![
                (0, "InitialUEMessage".to_owned()),
                (3, "id-initialUEMessage".to_owned()),
                (4, "ignore".to_owned()),
            ]
        );

        // Case 3: Trailing CRITICALITY optional group also omitted (DEFAULT ignore)
        let minimal_src = "{ INITIATING MESSAGE HandoverNotify PROCEDURE CODE id-HandoverNotification }";
        let (tokens3, eof3) = lex(minimal_src);
        let mut outer3 = TokenCursor::new(&tokens3, eof3);
        let span3 = recover_balanced(&mut outer3, |t| t.text == "{", |t| t.text == "}").unwrap();
        let mut inner3 = outer3.sub_cursor((span3.start as usize + 1)..(span3.end as usize - 1));
        let minimal_bindings = prog
            .execute(&mut inner3, |tok, lit| tok.text == lit, |c, _| ident(c))
            .unwrap();
        assert_eq!(
            minimal_bindings,
            vec![
                (0, "HandoverNotify".to_owned()),
                (3, "id-HandoverNotification".to_owned()),
            ]
        );
    }

    #[test]
    fn s1ap_invalid_syntax_produces_pinpoint_fatal_diagnostics() {
        let prog = build_s1ap_elementary_procedure_program();

        // 1. Committed optional group fails on second literal (`OUTCOME`)
        let bad_opt = "INITIATING MESSAGE S1SetupRequest SUCCESSFUL WRONG S1SetupResponse PROCEDURE CODE id-S1Setup";
        let (tokens, eof) = lex(bad_opt);
        let mut cursor = TokenCursor::new(&tokens, eof);
        let err = prog
            .execute(&mut cursor, |tok, lit| tok.text == lit, |c, _| ident(c))
            .unwrap_err();
        assert!(err.is_fatal);
        assert_eq!(err.token_pos, 4);
        assert_eq!(err.span, tokens[4].span);
        assert!(err.to_string().contains("expected literal 'OUTCOME'"));

        // 2. Trailing invalid keyword where optional CRITICALITY could appear
        let bad_tail =
            "INITIATING MESSAGE InitialUEMessage PROCEDURE CODE id-initialUEMessage BOGUS ignore";
        let (tokens2, eof2) = lex(bad_tail);
        let mut cursor2 = TokenCursor::new(&tokens2, eof2);
        let err2 = prog
            .execute(&mut cursor2, |tok, lit| tok.text == lit, |c, _| ident(c))
            .unwrap_err();
        assert!(err2.is_fatal);
        assert_eq!(err2.token_pos, 6);
        assert_eq!(err2.span, tokens2[6].span);
        assert!(err2.to_string().contains("unexpected trailing token"));

        // 3. Missing field value at EOF after `CRITICALITY`
        let bad_eof = "INITIATING MESSAGE InitialUEMessage PROCEDURE CODE id-initialUEMessage CRITICALITY";
        let (tokens3, eof3) = lex(bad_eof);
        let mut cursor3 = TokenCursor::new(&tokens3, eof3);
        let err3 = prog
            .execute(&mut cursor3, |tok, lit| tok.text == lit, |c, _| ident(c))
            .unwrap_err();
        assert!(err3.is_fatal);
        assert_eq!(err3.token_pos, 7);
        assert_eq!(err3.span, eof3);
        assert!(err3.to_string().contains("&criticality"));
    }

    #[test]
    fn syntax_vm_enforces_x681_10_12_d_and_supports_comma_and_field_leading_syntax() {
        // X.681 §10.12(d): `[WRAPPER [A &a] [B &b]] END-MARKER &end` forbids bare `WRAPPER`.
        let prog = SyntaxProgram::compile(vec![
            SyntaxNode::Optional(vec![
                SyntaxNode::Literal("WRAPPER".into()),
                SyntaxNode::Optional(vec![
                    SyntaxNode::Literal("A".into()),
                    SyntaxNode::Field {
                        field_name: "&a".into(),
                        field_idx: 0,
                    },
                ]),
                SyntaxNode::Optional(vec![
                    SyntaxNode::Literal("B".into()),
                    SyntaxNode::Field {
                        field_name: "&b".into(),
                        field_idx: 1,
                    },
                ]),
            ]),
            SyntaxNode::Literal("DONE".into()),
            SyntaxNode::Field {
                field_name: "&done".into(),
                field_idx: 2,
            },
        ])
        .unwrap();

        let (tokens, eof) = lex("WRAPPER DONE finalVal");
        let mut cursor = TokenCursor::new(&tokens, eof);
        let err = prog
            .execute(&mut cursor, |tok, lit| tok.text == lit, |c, _| ident(c))
            .unwrap_err();
        assert!(err.is_fatal);
        assert!(err.to_string().contains("X.681 §10.12(d)"));

        // Built-in `ABSTRACT-SYNTAX`: `{ &Type IDENTIFIED BY &id [HAS PROPERTY &property] }`
        // with a comma literal test in a second spec.
        let abs_syntax = SyntaxProgram::compile(vec![
            SyntaxNode::Field {
                field_name: "&Type".into(),
                field_idx: 0,
            },
            SyntaxNode::Literal("IDENTIFIED".into()),
            SyntaxNode::Literal("BY".into()),
            SyntaxNode::Field {
                field_name: "&id".into(),
                field_idx: 1,
            },
            SyntaxNode::Optional(vec![
                SyntaxNode::Literal(",".into()),
                SyntaxNode::Literal("HAS".into()),
                SyntaxNode::Literal("PROPERTY".into()),
                SyntaxNode::Field {
                    field_name: "&property".into(),
                    field_idx: 2,
                },
            ]),
        ])
        .unwrap();

        let (tokens2, eof2) = lex("MyPdu IDENTIFIED BY myOid , HAS PROPERTY myProp");
        let mut cursor2 = TokenCursor::new(&tokens2, eof2);
        let res = abs_syntax
            .execute(&mut cursor2, |tok, lit| tok.text == lit, |c, _| ident(c))
            .unwrap();
        assert_eq!(
            res,
            vec![
                (0, "MyPdu".to_owned()),
                (1, "myOid".to_owned()),
                (2, "myProp".to_owned()),
            ]
        );
    }
}
