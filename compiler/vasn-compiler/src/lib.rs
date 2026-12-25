//! `vasn-compiler`: Zero-dependency ASN.1 (ITU-T X.680–X.683) compiler library.
//!
//! Compiles ASN.1 modules into in-memory [`vasn_ir`] tables (for `vasn-tracer` and
//! `vasn-desktop`) as well as ahead-of-time hybrid APER/UPER Rust/C code (see `AGENTS.md §3`).

pub mod ast;
pub mod codegen;
pub mod lexer;
pub mod parser;
pub mod sema;

pub use ast::{
    ActualParameter, ActualParameterList, Assignment, AtNotation, AtScope, ComponentModifier,
    ComponentType, ComponentTypeLists, Constraint, ConstraintSpec, DefinedRef, ElementSetSpec,
    ElementSetSpecs, EnumItem, EnumeratedType, ExceptionSpec, Exports, ExtensionAddition,
    FieldSpec, FieldSpecKind, ImportFromModule, IntLiteral, ModuleDef, NamedConstraint,
    NamedNumber, NamedType, ObjectClass, ObjectClassAssignment, ObjectClassDefn, ObjectSet,
    ObjectSetElement, ObjectSetExpr, ObjectSetSpec, OidComponent, Parameter, ParameterList,
    PresenceConstraint, RangeEndpoint, RawTokenSlice, RestrictedStringKind, SequenceOfType,
    SetAssignment, SetAssignmentBody, SubtypeElement, SymbolRef, SyntaxTokenOrGroup, Tag,
    TagClass, TagDefault, TagMode, Type, TypeAssignment, TypeKind, Value, ValueKind,
    ValueOrObjectAssignment, ValueOrRawObject,
};
pub use codegen::{
    ApiExportPolicy, ChoicePlan, CodecDecisions, CodegenConfig, CodegenError, CodegenPlan,
    CodegenProfile, CodegenRule, CodegenStats, CostModel, DEFAULT_ARENA_REF_OPT_BYTES, DataModel,
    DecisionConfig, EdgeStorage, EmitOptions, EnumPlan, ExecTier, GeneratedCode, InlineHint,
    LogicalType, LoweredCodec, ModelConfig, OpenTypePlan, OptDelivery, OptDiagnostic,
    OptDiagnosticKind, OptionalRepr, RuleIrView, SeqOfDecision, SeqRootSegment, StructBodyPlan,
    StructPlan, TypeDecision, TypePlanKind, UnrollPolicy, UnrollReason, build_data_model,
    decide_codegen, generate_rust, lower_codec, plan_codegen,
};
pub use lexer::{Keyword, LexError, LexErrorKind, Token, TokenKind, lex, line_col};
pub use parser::{ParseError, ParseErrorKind, parse_module, parse_module_named, parse_modules};
pub use sema::{
    CompileStats, CompiledSchema, CompilerConfig, IocKindStats, SemaError, StoragePolicy,
    compile_files, compile_modules, compile_sources,
};

/// Target `vasn-ir` schema version emitted by this compiler.
pub const TARGET_IR_SCHEMA_VERSION: u32 = vasn_ir::IR_SCHEMA_VERSION;

/// Parser engine backing the compiler frontend.
pub const FRONTEND_PARSER_ENGINE: &str = vasn_peg::ENGINE_NAME;

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};

    use super::*;

    fn workspace_root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(Path::parent)
            .expect("workspace root")
            .to_path_buf()
    }

    #[test]
    fn compiler_links_ir_and_peg() {
        assert_eq!(TARGET_IR_SCHEMA_VERSION, vasn_ir::IR_SCHEMA_VERSION);
        assert_eq!(FRONTEND_PARSER_ENGINE, vasn_peg::ENGINE_NAME);
    }

    #[test]
    fn lexer_handles_inline_comments_nested_blocks_and_u64_max() {
        // Inline `-- ... --}|` (S1AP-IEs.asn:2548 quirk) & `-- ... -- -- Cond` (NR-RRC quirk)
        let src = r#"
            /* outer /* inner /* deep */ still outer */ done */
            Foo::= INTEGER (0..18446744073709551615) -- inline --}|
            -- first -- -- second comment to EOL
            bar
        "#;
        let tokens = lex(src).expect("lex should succeed");
        let kinds: Vec<&TokenKind> = tokens.iter().map(|t| &t.kind).collect();
        assert_eq!(
            kinds,
            vec![
                &TokenKind::UpperIdent("Foo".into()),
                &TokenKind::Assign,
                &TokenKind::Keyword(Keyword::Integer),
                &TokenKind::LParen,
                &TokenKind::Number("0".into()),
                &TokenKind::Range,
                &TokenKind::Number("18446744073709551615".into()),
                &TokenKind::RParen,
                &TokenKind::RBrace,
                &TokenKind::Pipe,
                &TokenKind::LowerIdent("bar".into()),
            ]
        );
    }

    #[test]
    fn lexer_distinguishes_all_91_reserved_words_and_amp_fields() {
        let reserved = [
            "ABSENT", "ABSTRACT-SYNTAX", "ALL", "APPLICATION", "AUTOMATIC", "BEGIN", "BIT",
            "BMPString", "BOOLEAN", "BY", "CHARACTER", "CHOICE", "CLASS", "COMPONENT",
            "COMPONENTS", "CONSTRAINED", "CONTAINING", "DATE", "DATE-TIME", "DEFAULT",
            "DEFINITIONS", "DURATION", "EMBEDDED", "ENCODED", "ENCODING-CONTROL", "END",
            "ENUMERATED", "EXCEPT", "EXPLICIT", "EXPORTS", "EXTENSIBILITY", "EXTERNAL", "FALSE",
            "FROM", "GeneralizedTime", "GeneralString", "GraphicString", "IA5String",
            "IDENTIFIER", "IMPLICIT", "IMPLIED", "IMPORTS", "INCLUDES", "INSTANCE",
            "INSTRUCTIONS", "INTEGER", "INTERSECTION", "ISO646String", "MAX", "MIN",
            "MINUS-INFINITY", "NOT-A-NUMBER", "NULL", "NumericString", "OBJECT",
            "ObjectDescriptor", "OCTET", "OF", "OID-IRI", "OPTIONAL", "PATTERN", "PDV",
            "PLUS-INFINITY", "PRESENT", "PrintableString", "PRIVATE", "REAL", "RELATIVE-OID",
            "RELATIVE-OID-IRI", "SEQUENCE", "SET", "SETTINGS", "SIZE", "STRING", "SYNTAX",
            "T61String", "TAGS", "TeletexString", "TIME", "TIME-OF-DAY", "TRUE",
            "TYPE-IDENTIFIER", "UNION", "UNIQUE", "UNIVERSAL", "UniversalString", "UTCTime",
            "UTF8String", "VideotexString", "VisibleString", "WITH",
        ];
        assert_eq!(reserved.len(), 91);
        for word in reserved {
            assert!(
                Keyword::from_word(word).is_some(),
                "missing reserved word: {word}"
            );
            let toks = lex(word).expect("lex keyword");
            assert_eq!(toks.len(), 1);
            assert!(matches!(toks[0].kind, TokenKind::Keyword(_)));
        }

        // X.681 field references
        let amp = lex("&TypeField &valueField &IE-List").unwrap();
        assert_eq!(amp[0].kind, TokenKind::AmpUpperIdent("&TypeField".into()));
        assert_eq!(amp[1].kind, TokenKind::AmpLowerIdent("&valueField".into()));
        assert_eq!(amp[2].kind, TokenKind::AmpUpperIdent("&IE-List".into()));
    }

    #[test]
    fn with_syntax_nested_double_brackets_parse_as_nested_optional_groups() {
        let src = r#"
            Test-WithSyntax DEFINITIONS AUTOMATIC TAGS ::= BEGIN
            MY-CLASS ::= CLASS {
                &A,
                &B OPTIONAL,
                &C OPTIONAL
            }
            WITH SYNTAX {
                FIRST &A
                [[SECOND &B] [THIRD &C]]
            }
            END
        "#;
        let m = parse_module(src).expect("nested [[...]] in WITH SYNTAX must parse cleanly");
        assert_eq!(m.assignments.len(), 1);
        let Assignment::ObjectClass(cls) = &m.assignments[0] else {
            panic!("expected ObjectClass assignment");
        };
        let ObjectClass::Defn(defn) = &cls.class else {
            panic!("expected inline CLASS definition");
        };
        let syntax = defn.with_syntax.as_ref().expect("WITH SYNTAX present");
        // Expect: Literal("FIRST"), Field("&A"), OptionalGroup([OptionalGroup([SECOND, &B]), OptionalGroup([THIRD, &C])])
        assert_eq!(syntax.len(), 3);
        match &syntax[2] {
            SyntaxTokenOrGroup::OptionalGroup(inner, _) => {
                assert_eq!(inner.len(), 2);
                assert!(matches!(inner[0], SyntaxTokenOrGroup::OptionalGroup(_, _)));
                assert!(matches!(inner[1], SyntaxTokenOrGroup::OptionalGroup(_, _)));
            }
            other => panic!("expected nested OptionalGroup, got {other:?}"),
        }
    }

    #[test]
    fn parse_fixture_x680_core() {
        let path = workspace_root().join("tests/fixtures/x680_core.asn");
        let src = fs::read_to_string(&path).expect("read x680_core.asn");
        let m = parse_module_named("x680_core.asn", &src)
            .unwrap_or_else(|e| panic!("failed to parse x680_core.asn:\n{e}"));

        assert_eq!(m.name, "X680-Core-Fixtures");
        assert_eq!(m.tag_default, TagDefault::Automatic);
        assert!(m.definitive_id.is_some());
        assert!(m.assignments.len() >= 30);

        // Verify WideCounter64 upper bound = u64::MAX parsed losslessly as i128!
        let wide = m.assignments.iter().find_map(|a| match a {
            Assignment::Type(t) if t.name == "WideCounter64" => Some(t),
            _ => None,
        });
        let wide = wide.expect("WideCounter64 present");
        match &wide.ty.constraints[0].spec {
            ConstraintSpec::Subtype(specs) => match &specs.root {
                ElementSetSpec::Element(elem) => match elem.as_ref() {
                    SubtypeElement::ValueRange {
                        upper: RangeEndpoint::Value(v),
                        ..
                    } => {
                        assert_eq!(
                            v.kind,
                            ValueKind::Integer(IntLiteral::I128(u64::MAX as i128))
                        );
                    }
                    other => panic!("unexpected WideCounter64 constraint: {other:?}"),
                },
                other => panic!("unexpected WideCounter64 constraint: {other:?}"),
            },
            other => panic!("unexpected constraint spec: {other:?}"),
        }
    }

    #[test]
    fn parse_fixture_rrc_mini() {
        let path = workspace_root().join("tests/fixtures/rrc_mini.asn");
        let src = fs::read_to_string(&path).expect("read rrc_mini.asn");
        let m = parse_module_named("rrc_mini.asn", &src)
            .unwrap_or_else(|e| panic!("failed to parse rrc_mini.asn:\n{e}"));

        assert_eq!(m.name, "RRC-Mini-Definitions");
        assert_eq!(m.tag_default, TagDefault::Automatic);
        assert!(m.assignments.len() >= 10);
    }

    #[test]
    fn parse_fixture_s1ap_mini_multi_module() {
        let dir = workspace_root().join("tests/fixtures/x681_x682_x683_s1ap_mini");
        let common = fs::read_to_string(dir.join("Mini-Common.asn")).expect("read Mini-Common");
        let containers =
            fs::read_to_string(dir.join("Mini-Containers.asn")).expect("read Mini-Containers");
        let pdu = fs::read_to_string(dir.join("Mini-PDU.asn")).expect("read Mini-PDU");

        let mods = parse_modules(&[
            ("Mini-Common.asn", &common),
            ("Mini-Containers.asn", &containers),
            ("Mini-PDU.asn", &pdu),
        ])
        .unwrap_or_else(|e| panic!("failed to parse s1ap_mini:\n{e}"));

        assert_eq!(mods.len(), 3);
        assert_eq!(mods[0].name, "Mini-Common");
        assert_eq!(mods[1].name, "Mini-Containers");
        assert_eq!(mods[2].name, "Mini-PDU");

        // Verify MiniAuditWrapper `@..procedureCode` parsed as Relative { up_levels: 1 }!
        let audit = mods[2].assignments.iter().find_map(|a| match a {
            Assignment::Type(t) if t.name == "MiniAuditWrapper" => Some(t),
            _ => None,
        });
        let audit = audit.expect("MiniAuditWrapper present");
        let TypeKind::Sequence(seq) = &audit.ty.kind else {
            panic!("expected SEQUENCE");
        };
        let ComponentType::Named { ty: env_ty, .. } = &seq.root_before[1] else {
            panic!("expected envelope field");
        };
        let TypeKind::Sequence(env_seq) = &env_ty.kind else {
            panic!("expected envelope SEQUENCE");
        };
        let ComponentType::Named { ty: payload_ty, .. } = &env_seq.root_before[1] else {
            panic!("expected payload field");
        };
        match &payload_ty.constraints[0].spec {
            ConstraintSpec::ComponentRelation { at_notations, .. } => {
                assert_eq!(at_notations.len(), 1);
                assert_eq!(at_notations[0].scope, AtScope::Relative { up_levels: 1 });
                assert_eq!(at_notations[0].path, vec!["procedureCode"]);
            }
            other => panic!("expected ComponentRelation, got {other:?}"),
        }

        // Verify `miniSetup` captured as Phase 1 RawBraced for Phase 2 WITH SYNTAX!
        let mini_setup = mods[2].assignments.iter().find_map(|a| match a {
            Assignment::ValueOrObject(v) if v.name == "miniSetup" => Some(v),
            _ => None,
        });
        let mini_setup = mini_setup.expect("miniSetup present");
        match &mini_setup.value {
            ValueOrRawObject::RawBraced(raw) => {
                assert!(raw.tokens.len() >= 10);
                assert_eq!(raw.tokens[0].as_word_str(), Some("INITIATING"));
                assert_eq!(raw.tokens[1].as_word_str(), Some("MESSAGE"));
            }
            other => panic!("expected RawBraced for miniSetup, got {other:?}"),
        }
    }

    #[test]
    fn parse_negative_fixture_bad_syntax_cut_returns_clean_error() {
        let path = workspace_root().join("tests/fixtures/negative/bad_syntax_cut.asn");
        let src = fs::read_to_string(&path).expect("read bad_syntax_cut.asn");
        let err = parse_module_named("bad_syntax_cut.asn", &src)
            .expect_err("bad_syntax_cut.asn must fail with ParseError");
        assert!(err.line >= 1);
        assert!(err.col >= 1);
        assert!(!err.to_string().is_empty());

        // Also test the syntax-only portion (without the unterminated block comment) to prove
        // `vasn-peg` cut diagnostics pinpoint line 11 (`missingType ,`).
        let syntax_only = src.split("/*").next().unwrap();
        let err2 = parse_module_named("bad_syntax_cut_syntax_only.asn", syntax_only)
            .expect_err("missing type must fail with syntax ParseError");
        assert!(matches!(err2.kind, ParseErrorKind::Syntax(_)));
        assert_eq!(err2.line, 11, "expected syntax error on line 11: {err2}");
    }

    #[test]
    fn lexer_edge_cases_and_errors() {
        // X.680 §12.2 Lexer Trap: `foo--bar` = `foo` + comment `--bar`
        let toks = lex("foo--bar\nbaz----qux").unwrap();
        assert_eq!(toks.len(), 3);
        assert_eq!(toks[0].kind, TokenKind::LowerIdent("foo".into()));
        assert_eq!(toks[1].kind, TokenKind::LowerIdent("baz".into()));
        assert_eq!(toks[2].kind, TokenKind::LowerIdent("qux".into()));

        // X.680 §11.8 non-breaking hyphen (U+2011) & §12.1.6 NBSP (U+00A0)
        let toks = lex("Foo\u{2011}Bar\u{00A0}::=\u{00A0}INTEGER").unwrap();
        assert_eq!(toks[0].kind, TokenKind::UpperIdent("Foo-Bar".into()));
        assert_eq!(toks[1].kind, TokenKind::Assign);
        assert_eq!(toks[2].kind, TokenKind::Keyword(Keyword::Integer));

        // Multiline CString whitespace stripping & doubled quote escaping (X.680 §12.14.1)
        let toks = lex("\"hello \"\"world\"\"  \n   next\"").unwrap();
        assert_eq!(toks[0].kind, TokenKind::CString("hello \"world\"next".into()));

        // Multiline BString / HString whitespace stripping & real numbers vs `..`
        let toks = lex("'1010 \n 0101'B 'CA \t FE'H 0..15 3.14e-2").unwrap();
        assert_eq!(toks[0].kind, TokenKind::BString("10100101".into()));
        assert_eq!(toks[1].kind, TokenKind::HString("CAFE".into()));
        assert_eq!(toks[2].kind, TokenKind::Number("0".into()));
        assert_eq!(toks[3].kind, TokenKind::Range);
        assert_eq!(toks[4].kind, TokenKind::Number("15".into()));
        assert_eq!(toks[5].kind, TokenKind::RealNumber("3.14e-2".into()));

        // Lexer error cases
        assert_eq!(
            lex("/* outer /* inner */").unwrap_err().kind,
            LexErrorKind::UnterminatedBlockComment
        );
        assert_eq!(
            lex("\"unterminated").unwrap_err().kind,
            LexErrorKind::UnterminatedCString
        );
        assert_eq!(
            lex("'102'B").unwrap_err().kind,
            LexErrorKind::InvalidBitStringChar('2')
        );
        assert_eq!(
            lex("'cafe'H").unwrap_err().kind,
            LexErrorKind::InvalidHexStringChar('c')
        );
        assert_eq!(
            lex("'01'X").unwrap_err().kind,
            LexErrorKind::InvalidBitOrHexSuffix(Some('X'))
        );
        assert_eq!(lex("&1").unwrap_err().kind, LexErrorKind::InvalidAmpersand);
    }

    #[test]
    fn parser_covers_advanced_x680_x681_x682_x683_constructs() {
        let src = r#"
            Advanced-Test { iso(1) 2 3 }
            DEFINITIONS PER INSTRUCTIONS IMPLICIT TAGS EXTENSIBILITY IMPLIED ::=
            BEGIN
            EXPORTS Foo, Bar{};
            IMPORTS
                Sym1,
                Sym2{}
            FROM Other-Mod { iso(1) 99 } WITH SUCCESSORS;

            -- Arbitrary-precision integer > i128::MAX fallback
            HugeInt ::= INTEGER (0..99999999999999999999999999999999999999999)

            -- Double ellipsis with trailing extension root (X.680 §25.1 alt 3 & 4)
            DoubleEllipsis ::= SEQUENCE {
                r1 INTEGER,
                ... ! 42,
                e1 BOOLEAN,
                [[ 2: v2a OCTET STRING OPTIONAL ]],
                ...,
                r2 NULL
            }
            LeadingEllipsis ::= SEQUENCE {
                ...,
                e1 BOOLEAN,
                ...,
                r2 INTEGER
            }

            -- Bare SIZE without outer parens & named SEQUENCE OF / SET OF
            BareSizeSeq ::= SEQUENCE SIZE (1..8) OF item INTEGER (0..255)
            BareSizeSet ::= SET SIZE (1..4) OF PrintableString (PATTERN "[A-Z]+")

            -- SelectionType, TaggedType, INSTANCE OF, CONTAINING ENCODED BY, CONSTRAINED BY
            MyChoice ::= CHOICE { a INTEGER, b BOOLEAN }
            Selected ::= a < MyChoice
            TaggedSeq ::= [APPLICATION 7] EXPLICIT SEQUENCE {
                f0 [0] IMPLICIT INTEGER,
                f1 [PRIVATE 1] BOOLEAN,
                f2 [UNIVERSAL 5] NULL
            }
            InstType ::= INSTANCE OF TYPE-IDENTIFIER ({MyTypes})
            EncBlob ::= OCTET STRING (CONTAINING MyChoice ENCODED BY myOid)
            EncOnly ::= BIT STRING (ENCODED BY myOid)
            UserCon ::= INTEGER (CONSTRAINED BY { -- custom -- INTEGER : 5, MyChoice })
            WithComp ::= SEQUENCE OF OCTET STRING (WITH COMPONENT (SIZE (1..16)))

            -- Set algebra keywords UNION / INTERSECTION / EXCEPT / ALL EXCEPT
            AlgebraInt ::= INTEGER (1..10 UNION 20..30 INTERSECTION 5..25)
            ValueSetDef INTEGER ::= { 1..10 | 20, ... }

            -- Multi-level @... AtNotation (3 dots => up_levels = 2)
            DeepAt ::= SEQUENCE {
                errId MY-ERR.&id ({MyErrs}),
                lvl1 SEQUENCE OF SEQUENCE {
                    val MY-ERR.&Type ({MyErrs}{@...errId})
                }
            }

            myOid OBJECT IDENTIFIER ::= { iso(1) member-body(2) 840 }
            END
        "#;

        let m = parse_module(src).unwrap_or_else(|e| panic!("advanced test failed:\n{e}"));
        assert_eq!(m.encoding_reference_default.as_deref(), Some("PER"));
        assert_eq!(m.tag_default, TagDefault::Implicit);
        assert!(m.extensibility_implied);
        assert_eq!(m.imports.len(), 1);
        assert_eq!(m.imports[0].selection, Some(ast::SelectionOption::WithSuccessors));

        // Verify HugeInt > i128::MAX stored losslessly as IntLiteral::Big
        let Assignment::Type(huge) = &m.assignments[0] else {
            panic!("expected HugeInt");
        };
        match &huge.ty.constraints[0].spec {
            ConstraintSpec::Subtype(specs) => match &specs.root {
                ElementSetSpec::Element(elem) => match elem.as_ref() {
                    SubtypeElement::ValueRange {
                        upper: RangeEndpoint::Value(v),
                        ..
                    } => {
                        assert_eq!(
                            v.kind,
                            ValueKind::Integer(IntLiteral::Big(
                                "99999999999999999999999999999999999999999".into()
                            ))
                        );
                    }
                    other => panic!("unexpected HugeInt range: {other:?}"),
                },
                other => panic!("unexpected HugeInt range: {other:?}"),
            },
            other => panic!("unexpected HugeInt constraint: {other:?}"),
        }

        // Verify DoubleEllipsis has root_before, exception=42, extensions, has_second_ellipsis, root_after
        let Assignment::Type(dbl) = &m.assignments[1] else {
            panic!("expected DoubleEllipsis");
        };
        let TypeKind::Sequence(seq) = &dbl.ty.kind else {
            panic!("expected SEQUENCE");
        };
        assert_eq!(seq.root_before.len(), 1);
        assert!(seq.extensible);
        assert!(seq.exception.is_some());
        assert_eq!(seq.extensions.len(), 2);
        assert!(seq.has_second_ellipsis);
        assert_eq!(seq.root_after.len(), 1);

        // Verify DeepAt `@...errId` => Relative { up_levels: 2 }
        let deep = m.assignments.iter().find_map(|a| match a {
            Assignment::Type(t) if t.name == "DeepAt" => Some(t),
            _ => None,
        });
        let TypeKind::Sequence(deep_seq) = &deep.unwrap().ty.kind else {
            panic!("expected DeepAt SEQUENCE");
        };
        let ComponentType::Named { ty: lvl1_ty, .. } = &deep_seq.root_before[1] else {
            panic!("expected lvl1");
        };
        let TypeKind::SequenceOf(sof) = &lvl1_ty.kind else {
            panic!("expected SEQUENCE OF");
        };
        let TypeKind::Sequence(inner_seq) = &sof.element.kind else {
            panic!("expected inner SEQUENCE");
        };
        let ComponentType::Named { ty: val_ty, .. } = &inner_seq.root_before[0] else {
            panic!("expected val");
        };
        match &val_ty.constraints[0].spec {
            ConstraintSpec::ComponentRelation { at_notations, .. } => {
                assert_eq!(at_notations[0].scope, AtScope::Relative { up_levels: 2 });
                assert_eq!(at_notations[0].path, vec!["errId"]);
            }
            other => panic!("expected ComponentRelation, got {other:?}"),
        }
    }

    #[test]
    fn parser_rejects_malformed_syntax_cleanly_without_panicking() {
        let bad_cases = [
            // Trailing comma in SEQUENCE
            "M DEFINITIONS ::= BEGIN A ::= SEQUENCE { x INTEGER, } END",
            // Trailing comma in ENUMERATED
            "M DEFINITIONS ::= BEGIN E ::= ENUMERATED { a, } END",
            // Dangling range
            "M DEFINITIONS ::= BEGIN I ::= INTEGER (0..) END",
            // Unclosed brace in object set
            "M DEFINITIONS ::= BEGIN S MY-CLASS ::= { { ID 1 } END",
            // Missing END
            "M DEFINITIONS ::= BEGIN A ::= BOOLEAN",
            // Trailing junk after END
            "M DEFINITIONS ::= BEGIN A ::= BOOLEAN END EXTRA",
        ];
        for (idx, src) in bad_cases.iter().enumerate() {
            let err = parse_module(src)
                .expect_err(&format!("bad syntax case #{idx} must return ParseError"));
            assert!(err.line >= 1 && err.col >= 1);
            assert!(!err.to_string().is_empty());
        }
    }

    #[test]
    fn phase2_semantic_negative_fixtures_are_syntactically_valid() {
        let dir = workspace_root().join("tests/fixtures/negative");
        for name in [
            "circular_param.asn",
            "non_ascending_enum_ext.asn",
            "unresolved_import.asn",
        ] {
            let src = fs::read_to_string(dir.join(name)).expect("read semantic negative fixture");
            parse_module_named(name, &src)
                .unwrap_or_else(|e| panic!("{name} should parse cleanly in Phase 1:\n{e}"));
        }
    }

    #[test]
    fn stress_parse_all_21_real_3gpp_wireshark_specs() {
        let base = workspace_root().join(".specs/3gpp");
        if !base.exists() {
            // Gracefully skip if local `.specs/3gpp/` corpus is not present (e.g., clean CI).
            return;
        }

        let mut files = Vec::new();
        for sub in ["s1ap", "lte-rrc", "nr-rrc"] {
            let dir = base.join(sub);
            if dir.exists() {
                for entry in fs::read_dir(&dir).expect("read 3gpp subdir") {
                    let path = entry.expect("dir entry").path();
                    if path.extension().and_then(|s| s.to_str()) == Some("asn") {
                        files.push(path);
                    }
                }
            }
        }
        files.sort();
        assert_eq!(
            files.len(),
            21,
            "expected all 21 real Wireshark 3GPP ASN.1 files in .specs/3gpp/"
        );

        let mut total_lines = 0usize;
        let mut total_assignments = 0usize;
        let mut empty_object_sets = 0usize;
        let mut class_defs = 0usize;
        let mut failures = Vec::new();

        for path in &files {
            let rel = path
                .strip_prefix(&base)
                .unwrap_or(path)
                .display()
                .to_string();
            let src = fs::read_to_string(path).expect("read 3GPP file");
            total_lines += src.lines().count();
            match parse_module_named(&rel, &src) {
                Ok(m) => {
                    total_assignments += m.assignments.len();
                    for a in &m.assignments {
                        match a {
                            Assignment::ObjectClass(_) => class_defs += 1,
                            Assignment::ValueSetOrObjectSet(s) => {
                                if let SetAssignmentBody::ObjectSet { spec, .. } = &s.body {
                                    if spec.root.is_none()
                                        && spec.extensible
                                        && spec.additional.is_none()
                                    {
                                        empty_object_sets += 1;
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                }
                Err(e) => {
                    failures.push(format!("{rel}: {e}"));
                }
            }
        }

        assert!(
            failures.is_empty(),
            "Failed to parse {}/{} 3GPP files:\n{}",
            failures.len(),
            files.len(),
            failures.join("\n\n")
        );
        assert_eq!(files.len(), 21);
        assert!(total_lines > 50_000, "expected >50k lines, got {total_lines}");
        assert!(
            total_assignments > 2_000,
            "expected >2000 assignments across 3GPP corpus, got {total_assignments}"
        );
        assert!(
            class_defs >= 5,
            "expected >=5 S1AP CLASS definitions, got {class_defs}"
        );
        assert!(
            empty_object_sets >= 100,
            "expected >=100 empty extensible {{ ... }} object sets in S1AP, got {empty_object_sets}"
        );
    }

    fn find_type_by_name(schema: &CompiledSchema, name: &str) -> vasn_ir::TypeId {
        let debug = schema.tables.debug.as_ref().expect("debug meta enabled");
        let view = debug.as_view();
        for idx in 0..schema.tables.aper_types.len() {
            let tid = vasn_ir::TypeId::new(idx as u32);
            if view.type_name(tid) == Some(name) {
                return tid;
            }
        }
        panic!("type '{name}' not found in compiled IR");
    }

    #[test]
    fn sema_compiles_x680_core_with_exact_aper_uper_regimes_and_constraints() {
        let path = workspace_root().join("tests/fixtures/x680_core.asn");
        let schema =
            compile_files(&[&path], &CompilerConfig::default()).expect("compile x680_core.asn");
        assert_eq!(vasn_ir::IrValidator::validate(&schema.tables.as_view()), Ok(()));

        // 1. APER vs UPER constrained integer regimes (X.691 §11.5.7 vs §11.5.6)
        let u8_tid = find_type_by_name(&schema, "UnsignedByte");
        let u8_aper = schema.tables.aper_types[u8_tid.index()];
        let u8_uper = schema.tables.uper_types[u8_tid.index()];
        assert_eq!(u8_aper.regime(), Some(vasn_ir::AperRegime::OneOctetAligned));
        assert_eq!(u8_uper.regime(), Some(vasn_ir::UperRegime::ConstrainedBitField));
        assert_eq!(u8_uper.bit_width, 8);

        // WideCounter64 (0..u64::MAX) -> WideRangeEntry, IndefiniteAligned (8 octets) in APER, 64b in UPER
        let wide_tid = find_type_by_name(&schema, "WideCounter64");
        let wide_aper = schema.tables.aper_types[wide_tid.index()];
        let wide_uper = schema.tables.uper_types[wide_tid.index()];
        assert_eq!(wide_aper.regime(), Some(vasn_ir::AperRegime::IndefiniteAligned));
        assert_eq!(wide_aper.bit_width, 8);
        assert_eq!(wide_uper.regime(), Some(vasn_ir::UperRegime::ConstrainedBitField));
        assert_eq!(wide_uper.bit_width, 64);
        assert_ne!(wide_aper.payload_start, vasn_ir::NO_PAYLOAD);
        let wide_entry = schema.tables.wide_ranges[wide_aper.payload_start as usize];
        assert_eq!(wide_entry.lb, 0);
        assert_eq!(wide_entry.ub, u64::MAX as i128);

        // 2. ENUMERATED canonical ascending root sort (ExplicitRootEnum: idle(0), suspended(5), active(10))
        let enum_tid = find_type_by_name(&schema, "ExplicitRootEnum");
        let enum_desc = schema.tables.aper_types[enum_tid.index()];
        let start = enum_desc.payload_start as usize;
        let vals: Vec<i64> = schema.tables.enum_values[start..start + 3]
            .iter()
            .map(|e| e.value)
            .collect();
        assert_eq!(vals, vec![0, 5, 10]);

        // 3. Fixed BIT STRING / OCTET STRING alignment & InlineScalar / InlineBytes storage
        let bits20 = find_type_by_name(&schema, "FixedBits20");
        assert_eq!(
            schema.tables.aper_types[bits20.index()].regime(),
            Some(vasn_ir::AperRegime::FixedAligned)
        );
        assert_eq!(
            schema.tables.aper_types[bits20.index()].storage(),
            Some(vasn_ir::StorageRepr::InlineScalar)
        );
        assert_eq!(schema.tables.aper_types[bits20.index()].fixed_bit_width, 20);

        let oct2 = find_type_by_name(&schema, "FixedOctets2");
        assert_eq!(
            schema.tables.aper_types[oct2.index()].regime(),
            Some(vasn_ir::AperRegime::FixedUnaligned)
        );
        assert_eq!(
            schema.tables.aper_types[oct2.index()].storage(),
            Some(vasn_ir::StorageRepr::InlineBytes)
        );
        let oct3 = find_type_by_name(&schema, "FixedOctets3");
        assert_eq!(
            schema.tables.aper_types[oct3.index()].regime(),
            Some(vasn_ir::AperRegime::FixedAligned)
        );
        assert_eq!(
            schema.tables.aper_types[oct3.index()].storage(),
            Some(vasn_ir::StorageRepr::InlineBytes)
        );

        // 4. Known-multiplier string permitted alphabet (HexVisible: 16 chars -> b_A=4, b_U=4, compacted)
        let hex_tid = find_type_by_name(&schema, "HexVisible");
        let hex_aper = schema.tables.aper_types[hex_tid.index()];
        let hex_uper = schema.tables.uper_types[hex_tid.index()];
        assert_eq!(hex_aper.bit_width, 4);
        assert_eq!(hex_uper.bit_width, 4);
        assert!(vasn_ir::TypeFlags::has(hex_aper.flags, vasn_ir::TypeFlags::COMPACT_ALPHA));
        assert!(vasn_ir::TypeFlags::has(hex_uper.flags, vasn_ir::TypeFlags::COMPACT_ALPHA));

        // 5. UTF8String ignores SIZE constraint (X.691 §10.3.7)
        let utf8_tid = find_type_by_name(&schema, "DisplayUtf8");
        assert_eq!(
            schema.tables.aper_types[utf8_tid.index()].regime(),
            Some(vasn_ir::AperRegime::VariableUnconstrained)
        );

        // 6. TelemetryRecord: COMPONENTS OF CommonHeader expanded + 2 [[ ... ]] ExtGroupEntrys + 6 preamble bits
        let tel_tid = find_type_by_name(&schema, "TelemetryRecord");
        let tel_desc = schema.tables.aper_types[tel_tid.index()];
        assert_eq!(tel_desc.payload_count, 8); // 2 from CommonHeader + 6 own root components
        assert_eq!(tel_desc.ext_count, 4); // 2 + 2 inside [[ 2: ... ]] and [[ 3: ... ]]
        assert_eq!(tel_desc.preamble_bits, 6);
        assert_eq!(schema.tables.ext_groups.len(), 2);
        assert_eq!(schema.tables.ext_groups[0].version, 2);
        assert_eq!(schema.tables.ext_groups[1].version, 3);

        // 7. CONTAINING BitString vs OctetString (X.691 §11.1.3.2)
        let bit_cont = find_type_by_name(&schema, "BitContainer");
        let oct_cont = find_type_by_name(&schema, "OctetContainer");
        let inner_tid = find_type_by_name(&schema, "InnerPayload");
        assert_eq!(schema.tables.aper_types[bit_cont.index()].payload_start, inner_tid.as_u32());
        assert_eq!(
            schema.tables.uper_types[bit_cont.index()].regime(),
            Some(vasn_ir::UperRegime::ContainingBitString)
        );
        assert!(vasn_ir::TypeFlags::has(
            schema.tables.aper_types[bit_cont.index()].flags,
            vasn_ir::TypeFlags::CONTAINING_BITSTR
        ));
        assert_eq!(schema.tables.aper_types[oct_cont.index()].payload_start, inner_tid.as_u32());
    }

    #[test]
    fn sema_compiles_s1ap_mini_and_rrc_mini_with_ioc_monomorph_and_opt_plan() {
        // Multi-module S1AP-mini (X.681 WITH SYNTAX + X.682 @.. + X.683 monomorph)
        let dir = workspace_root().join("tests/fixtures/x681_x682_x683_s1ap_mini");
        let mut cfg = CompilerConfig::default();
        cfg.path_caps
            .insert("MiniSetupRequest.protocolIEs".to_owned(), 16);
        let schema = compile_files(
            &[
                dir.join("Mini-Common.asn"),
                dir.join("Mini-Containers.asn"),
                dir.join("Mini-PDU.asn"),
            ],
            &cfg,
        )
        .expect("compile s1ap_mini");
        assert_eq!(vasn_ir::IrValidator::validate(&schema.tables.as_view()), Ok(()));
        assert!(schema.stats.ioc_kinds.dense_lut >= 1);
        assert!(schema.stats.ioc_kinds.empty >= 1);

        // Verify MiniSetupRequest.protocolIEs received StaticCapVec(16) override
        let req_tid = find_type_by_name(&schema, "MiniSetupRequest");
        let req_desc = schema.tables.aper_types[req_tid.index()];
        let first_member = schema.tables.members[req_desc.payload_start as usize];
        let cont_desc = schema.tables.aper_types[first_member.type_id.index()];
        assert_eq!(cont_desc.storage(), Some(vasn_ir::StorageRepr::StaticCapVec));
        assert_eq!(cont_desc.static_cap, 16);

        // Verify RRC-mini compiles with ExtGroups + ContainingBitString and Phase 2 recognizes BatchConstrainedInt
        let rrc_path = workspace_root().join("tests/fixtures/rrc_mini.asn");
        let rrc = compile_files(&[&rrc_path], &CompilerConfig::default()).expect("compile rrc_mini");
        assert_eq!(vasn_ir::IrValidator::validate(&rrc.tables.as_view()), Ok(()));
        let batch_tid = find_type_by_name(&rrc, "MiniMeasurementBatch");
        let rrc_view = rrc.tables.as_view();
        let uper_plan = crate::codegen::plan_codegen(
            &rrc_view,
            &crate::codegen::CodegenConfig {
                rule: crate::codegen::CodegenRule::Uper,
                roots: vec!["MiniMeasurementBatch".to_owned()],
                ..crate::codegen::CodegenConfig::default()
            },
        )
        .expect("plan rrc_mini UPER");
        let uper_ir = crate::codegen::RuleIrView::new(&rrc_view, crate::codegen::CodegenRule::Uper);
        assert!(
            matches!(
                uper_plan.decisions.seq_of_decision(&uper_ir, batch_tid),
                crate::codegen::SeqOfDecision::BatchInt(_)
            ),
            "Phase 2 CodecDecisions must recognize MiniMeasurementBatch as BatchInt"
        );
        assert_eq!(rrc.tables.ext_groups.len(), 5);
    }

    #[test]
    fn sema_rejects_all_four_negative_fixtures_cleanly() {
        let dir = workspace_root().join("tests/fixtures/negative");
        let cfg = CompilerConfig::default();

        let err_circ = compile_files(&[dir.join("circular_param.asn")], &cfg)
            .expect_err("circular_param.asn must fail");
        assert!(
            matches!(err_circ, SemaError::CircularParameterization { .. }),
            "expected CircularParameterization, got {err_circ:?}"
        );

        let err_enum = compile_files(&[dir.join("non_ascending_enum_ext.asn")], &cfg)
            .expect_err("non_ascending_enum_ext.asn must fail");
        assert!(
            matches!(
                err_enum,
                SemaError::NonAscendingEnumExtension {
                    value: 5,
                    previous: 10,
                    ..
                }
            ),
            "expected NonAscendingEnumExtension(5 <= 10), got {err_enum:?}"
        );

        let err_imp = compile_files(&[dir.join("unresolved_import.asn")], &cfg)
            .expect_err("unresolved_import.asn must fail");
        assert!(
            matches!(err_imp, SemaError::UnresolvedImport { .. }),
            "expected UnresolvedImport, got {err_imp:?}"
        );

        let err_syn = compile_files(&[dir.join("bad_syntax_cut.asn")], &cfg)
            .expect_err("bad_syntax_cut.asn must fail");
        assert!(
            matches!(err_syn, SemaError::Parse(_)),
            "expected Parse error, got {err_syn:?}"
        );
    }

    #[test]
    fn sema_enforces_x683_finiteness_vs_guarded_recursion_and_string_16bit_boundary() {
        // 1. X.683 §8.7 infinite monomorphization (`List2 { [0] T }`) MUST be rejected cleanly.
        let infinite_src = r#"
            Inf-Mod DEFINITIONS AUTOMATIC TAGS ::= BEGIN
            List2 { T } ::= SEQUENCE {
                elem T,
                next List2 { [0] T } OPTIONAL
            }
            Bad ::= List2 { INTEGER }
            END
        "#;
        let err = compile_sources(&[("inf.asn", infinite_src)], &CompilerConfig::default())
            .expect_err("List2 { [0] T } must fail X.683 §8.7 finiteness check");
        assert!(matches!(err, SemaError::CircularParameterization { .. }));

        // 2. X.683 §8.7/§8.8 valid guarded recursive template (`List1 { T }`) MUST succeed.
        //    AND test X.691 §30.5.6 vs §30.5.7 `aub * b_A == 16` boundary + SET canonical tag order!
        let valid_src = r#"
            Valid-Mod DEFINITIONS EXPLICIT TAGS ::= BEGIN
            List1 { T } ::= SEQUENCE {
                elem T,
                next List1 { T } OPTIONAL
            }
            IntList ::= List1 { INTEGER (0..15) }
            Fixed16b ::= IA5String (SIZE (2))
            Var16b   ::= IA5String (SIZE (1..2))
            SortedSet ::= SET {
                z [5] INTEGER,
                a [1] BOOLEAN,
                m [3] NULL
            }
            END
        "#;
        let schema = compile_sources(&[("valid.asn", valid_src)], &CompilerConfig::default())
            .expect("valid guarded recursion + 16b string boundary must succeed");
        assert_eq!(vasn_ir::IrValidator::validate(&schema.tables.as_view()), Ok(()));

        // IA5String (SIZE(2)): aub*b_A == 16 -> FixedUnaligned (§30.5.6)
        let f16 = find_type_by_name(&schema, "Fixed16b");
        assert_eq!(
            schema.tables.aper_types[f16.index()].regime(),
            Some(vasn_ir::AperRegime::FixedUnaligned)
        );
        assert!(!vasn_ir::TypeFlags::has(
            schema.tables.aper_types[f16.index()].flags,
            vasn_ir::TypeFlags::ALIGN_PAYLOAD
        ));

        // IA5String (SIZE(1..2)): aub*b_A == 16 -> VariableConstrained WITH ALIGN_PAYLOAD (§30.5.7)
        let v16 = find_type_by_name(&schema, "Var16b");
        assert_eq!(
            schema.tables.aper_types[v16.index()].regime(),
            Some(vasn_ir::AperRegime::VariableConstrained)
        );
        assert!(vasn_ir::TypeFlags::has(
            schema.tables.aper_types[v16.index()].flags,
            vasn_ir::TypeFlags::ALIGN_PAYLOAD
        ));

        // SET canonical tag order: [1] a < [3] m < [5] z (X.691 §10.2, §21)
        let set_tid = find_type_by_name(&schema, "SortedSet");
        let set_desc = schema.tables.aper_types[set_tid.index()];
        let dbg = schema.tables.debug.as_ref().unwrap().as_view();
        let names: Vec<&str> = (0..3)
            .map(|i| {
                dbg.member_name(vasn_ir::MemberId::new(set_desc.payload_start + i))
                    .unwrap()
            })
            .collect();
        assert_eq!(names, vec!["a", "m", "z"]);
    }

    #[test]
    fn sema_compiles_all_three_real_3gpp_wireshark_suites() {
        let base = workspace_root().join(".specs/3gpp");
        if !base.exists() {
            return;
        }

        let collect_asn = |sub: &str| -> Vec<PathBuf> {
            let mut v: Vec<PathBuf> = fs::read_dir(base.join(sub))
                .expect("read 3gpp subdir")
                .map(|e| e.expect("entry").path())
                .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("asn"))
                .collect();
            v.sort();
            v
        };

        // 1. S1AP (7 files)
        let s1ap_files = collect_asn("s1ap");
        let mut s1ap_cfg = CompilerConfig::default();
        s1ap_cfg
            .path_caps
            .insert("S1SetupRequest.protocolIEs".to_owned(), 16);
        let s1ap = compile_files(&s1ap_files, &s1ap_cfg).expect("compile real 3GPP S1AP");
        assert_eq!(vasn_ir::IrValidator::validate(&s1ap.tables.as_view()), Ok(()));

        // PLMNidentity -> InlineBytes (SIZE(3))
        let plmn_tid = find_type_by_name(&s1ap, "PLMNidentity");
        assert_eq!(
            s1ap.tables.aper_types[plmn_tid.index()].storage(),
            Some(vasn_ir::StorageRepr::InlineBytes)
        );
        // ENB-ID.macroENB-ID -> InlineScalar, fixed_bit_width == 20
        let macro_enb_tid = find_type_by_name(&s1ap, "ENB-ID.macroENB-ID");
        assert_eq!(
            s1ap.tables.aper_types[macro_enb_tid.index()].storage(),
            Some(vasn_ir::StorageRepr::InlineScalar)
        );
        assert_eq!(s1ap.tables.aper_types[macro_enb_tid.index()].fixed_bit_width, 20);

        // S1AP-ELEMENTARY-PROCEDURES -> DenseLut (key 17 -> S1SetupRequest)
        let dbg = s1ap.tables.debug.as_ref().unwrap().as_view();
        let view = s1ap.tables.as_view();
        let ep_id = (0..s1ap.tables.ioc.sets.len())
            .map(|i| vasn_ir::IocSetId::new(i as u32))
            .find(|&sid| dbg.ioc_set_name(sid) == Some("S1AP-ELEMENTARY-PROCEDURES.&InitiatingMessage"))
            .expect("S1AP-ELEMENTARY-PROCEDURES.&InitiatingMessage IOC set");
        assert_eq!(
            s1ap.tables.ioc.sets[ep_id.index()].dispatch_kind(),
            Some(vasn_ir::IocDispatchKind::DenseLut)
        );
        let s1setup_tid = find_type_by_name(&s1ap, "S1SetupRequest");
        assert_eq!(
            view.ioc.lookup_with_criticality(ep_id, 17),
            (vasn_ir::IocLookupResult::Matched(s1setup_tid), Some(0))
        );

        // S1SetupRequestIEs -> SimdSoaU16 (key 59 -> Global-ENB-ID)
        let ies_id = (0..s1ap.tables.ioc.sets.len())
            .map(|i| vasn_ir::IocSetId::new(i as u32))
            .find(|&sid| dbg.ioc_set_name(sid) == Some("S1SetupRequestIEs"))
            .expect("S1SetupRequestIEs IOC set");
        assert_eq!(
            s1ap.tables.ioc.sets[ies_id.index()].dispatch_kind(),
            Some(vasn_ir::IocDispatchKind::SimdSoaU16)
        );
        let genb_tid = find_type_by_name(&s1ap, "Global-ENB-ID");
        assert_eq!(
            view.ioc.lookup(ies_id, 59),
            vasn_ir::IocLookupResult::Matched(genb_tid)
        );

        // 2. LTE-RRC (8 files)
        let lte_files = collect_asn("lte-rrc");
        let lte = compile_files(&lte_files, &CompilerConfig::default())
            .expect("compile real 3GPP LTE-RRC");
        assert_eq!(vasn_ir::IrValidator::validate(&lte.tables.as_view()), Ok(()));
        assert!(lte.stats.ext_group_count > 400);

        // 3. NR-RRC (6 files)
        let nr_files = collect_asn("nr-rrc");
        let nr = compile_files(&nr_files, &CompilerConfig::default())
            .expect("compile real 3GPP NR-RRC");
        assert_eq!(vasn_ir::IrValidator::validate(&nr.tables.as_view()), Ok(()));
        assert!(nr.stats.ext_group_count > 400);
        let _ = find_type_by_name(&nr, "UL-CCCH-Message");

        // Regression [HIGH-1]: Verify forward-referenced top-level CONTAINING types in NR-RRC
        // (`SDT-Config-r17.sdt-MAC-PHY-CG-Config-r17.setup` -> `SDT-CG-Config-r17`, and
        //  `SCellConfig.sCellSIB20-r17.setup` -> `SCellSIB20-r17`) have MemberFlags::CONTAINING
        // and valid inner TypeId in `default_or_ioc`!
        let nr_dbg = nr.tables.debug.as_ref().unwrap().as_view();
        for (choice_name, expected_target) in [
            ("SDT-Config-r17.sdt-MAC-PHY-CG-Config-r17", "SDT-CG-Config-r17"),
            ("SCellConfig.sCellSIB20-r17", "SCellSIB20-r17"),
        ] {
            let choice_tid = find_type_by_name(&nr, choice_name);
            let choice_desc = nr.tables.aper_types[choice_tid.index()];
            let start = choice_desc.payload_start as usize;
            let total = usize::from(choice_desc.payload_count) + usize::from(choice_desc.ext_count);
            let setup_member = (start..start + total)
                .map(|i| (i, nr.tables.members[i]))
                .find(|&(i, _)| nr_dbg.member_name(vasn_ir::MemberId::new(i as u32)) == Some("setup"))
                .expect("setup alternative present")
                .1;
            assert!(
                vasn_ir::MemberFlags::has(setup_member.flags, vasn_ir::MemberFlags::CONTAINING),
                "{choice_name}.setup must carry MemberFlags::CONTAINING"
            );
            assert_ne!(
                setup_member.default_or_ioc,
                vasn_ir::NO_DEFAULT_OR_IOC,
                "{choice_name}.setup must carry inner CONTAINING TypeId in default_or_ioc"
            );
            let expected_tid = find_type_by_name(&nr, expected_target);
            let expected_inner = nr.tables.aper_types[expected_tid.index()].payload_start;
            assert_eq!(
                setup_member.default_or_ioc, expected_inner,
                "{choice_name}.setup default_or_ioc must point to inner CONTAINING target"
            );
        }
    }

    #[test]
    fn regression_audit_critical1_outer_constraints_on_parameterized_instantiations() {
        let src = r#"
            Audit-Crit1 DEFINITIONS AUTOMATIC TAGS ::= BEGIN
            ParamInt { INTEGER : hi } ::= INTEGER (0..hi)
            BoundedParamInt ::= ParamInt { 100 } (5..10)
            UnboundedParamInt ::= ParamInt { 100 }

            ParamList { T } ::= SEQUENCE OF T
            BoundedParamList ::= ParamList { INTEGER (0..7) } (SIZE (1..4))
            UnboundedParamList ::= ParamList { INTEGER (0..7) }
            END
        "#;
        let schema =
            compile_sources(&[("crit1.asn", src)], &CompilerConfig::default()).expect("compile");
        assert_eq!(vasn_ir::IrValidator::validate(&schema.tables.as_view()), Ok(()));

        // BoundedParamInt must reflect (5..10): lb=5, range=6, bits=3 (NOT 0..100!)
        let b_int = find_type_by_name(&schema, "BoundedParamInt");
        let b_int_aper = schema.tables.aper_types[b_int.index()];
        assert_eq!(b_int_aper.type_kind(), Some(vasn_ir::TypeKind::Integer));
        assert_eq!(b_int_aper.lb_or_aux, 5);
        assert_eq!(b_int_aper.range_or_ub, 6);
        assert_eq!(b_int_aper.bit_width, 3);
        assert_eq!(b_int_aper.regime(), Some(vasn_ir::AperRegime::ConstrainedBitField));

        // UnboundedParamInt must remain 0..100 (range=101, bits=7)
        let u_int = find_type_by_name(&schema, "UnboundedParamInt");
        let u_int_target = if schema.tables.aper_types[u_int.index()].type_kind()
            == Some(vasn_ir::TypeKind::Alias)
        {
            vasn_ir::TypeId::new(schema.tables.aper_types[u_int.index()].payload_start)
        } else {
            u_int
        };
        assert_eq!(schema.tables.aper_types[u_int_target.index()].lb_or_aux, 0);
        assert_eq!(schema.tables.aper_types[u_int_target.index()].range_or_ub, 101);

        // BoundedParamList must reflect SIZE (1..4): VariableConstrained, lb=1, ub=4!
        let b_list = find_type_by_name(&schema, "BoundedParamList");
        let b_list_aper = schema.tables.aper_types[b_list.index()];
        assert_eq!(b_list_aper.type_kind(), Some(vasn_ir::TypeKind::SequenceOf));
        assert_eq!(b_list_aper.lb_or_aux, 1);
        assert_eq!(b_list_aper.range_or_ub, 4);
        assert_eq!(
            b_list_aper.regime(),
            Some(vasn_ir::AperRegime::VariableConstrained)
        );
    }

    #[test]
    fn regression_audit_critical2_forwarded_constrained_type_param_no_cache_collision() {
        let src = r#"
            Audit-Crit2 DEFINITIONS AUTOMATIC TAGS ::= BEGIN
            Inner { U } ::= SEQUENCE { x U }
            Outer { T } ::= Inner { [0] T }
            A ::= Outer { INTEGER (0..7) }
            B ::= Outer { INTEGER (0..255) }
            END
        "#;
        let schema =
            compile_sources(&[("crit2.asn", src)], &CompilerConfig::default()).expect("compile");
        assert_eq!(vasn_ir::IrValidator::validate(&schema.tables.as_view()), Ok(()));

        let resolve_seq = |name: &str| -> vasn_ir::TypeId {
            let mut tid = find_type_by_name(&schema, name);
            for _ in 0..8 {
                if schema.tables.aper_types[tid.index()].type_kind()
                    == Some(vasn_ir::TypeKind::Alias)
                {
                    tid = vasn_ir::TypeId::new(schema.tables.aper_types[tid.index()].payload_start);
                } else {
                    break;
                }
            }
            tid
        };

        let a_seq = resolve_seq("A");
        let b_seq = resolve_seq("B");
        assert_ne!(a_seq, b_seq, "A and B must NOT alias in monomorphization cache");

        let a_x = schema.tables.members[schema.tables.aper_types[a_seq.index()].payload_start as usize].type_id;
        let b_x = schema.tables.members[schema.tables.aper_types[b_seq.index()].payload_start as usize].type_id;

        assert_eq!(schema.tables.uper_types[a_x.index()].bit_width, 3);
        assert_eq!(schema.tables.aper_types[a_x.index()].regime(), Some(vasn_ir::AperRegime::ConstrainedBitField));
        assert_eq!(schema.tables.uper_types[b_x.index()].bit_width, 8);
        assert_eq!(schema.tables.aper_types[b_x.index()].regime(), Some(vasn_ir::AperRegime::OneOctetAligned));
    }

    #[test]
    fn regression_audit_high1_forward_containing_and_open_type_member_backfill() {
        let src = r#"
            Audit-High1 DEFINITIONS AUTOMATIC TAGS ::= BEGIN
            Holder ::= SEQUENCE {
                oct  FwdOctet,
                bits FwdBits
            }
            FwdOctet ::= OCTET STRING (CONTAINING InnerMsg)
            FwdBits  ::= BIT STRING (CONTAINING InnerMsg)
            InnerMsg ::= SEQUENCE { flag BOOLEAN }
            END
        "#;
        let schema =
            compile_sources(&[("high1.asn", src)], &CompilerConfig::default()).expect("compile");
        assert_eq!(vasn_ir::IrValidator::validate(&schema.tables.as_view()), Ok(()));

        let holder = find_type_by_name(&schema, "Holder");
        let inner = find_type_by_name(&schema, "InnerMsg");
        let start = schema.tables.aper_types[holder.index()].payload_start as usize;

        let oct_m = schema.tables.members[start];
        assert!(vasn_ir::MemberFlags::has(oct_m.flags, vasn_ir::MemberFlags::CONTAINING));
        assert_eq!(oct_m.default_or_ioc, inner.as_u32());

        let bits_m = schema.tables.members[start + 1];
        assert!(vasn_ir::MemberFlags::has(bits_m.flags, vasn_ir::MemberFlags::CONTAINING));
        assert_eq!(bits_m.default_or_ioc, inner.as_u32());
    }

    #[test]
    fn regression_audit_high2_extension_component_relation_unique_and_offset() {
        let src = r#"
            Audit-High2 DEFINITIONS AUTOMATIC TAGS ::= BEGIN
            MY-CLASS ::= CLASS {
                &id   INTEGER (0..255) UNIQUE,
                &Type
            } WITH SYNTAX { ID &id TYPE &Type }

            MySet MY-CLASS ::= {
                { ID 1 TYPE BOOLEAN } |
                { ID 2 TYPE INTEGER (0..15) },
                ...
            }

            ExtOpenSeq ::= SEQUENCE {
                id  MY-CLASS.&id ({MySet}),
                ...,
                val MY-CLASS.&Type ({MySet}{@id}) OPTIONAL
            }

            OuterWrap ::= SEQUENCE {
                outerTag INTEGER (0..7),
                nested   ExtOpenSeq
            }
            END
        "#;
        let schema =
            compile_sources(&[("high2.asn", src)], &CompilerConfig::default()).expect("compile");
        assert_eq!(vasn_ir::IrValidator::validate(&schema.tables.as_view()), Ok(()));

        let seq_tid = find_type_by_name(&schema, "ExtOpenSeq");
        let seq_desc = schema.tables.aper_types[seq_tid.index()];
        assert_eq!(seq_desc.payload_count, 1);
        assert_eq!(seq_desc.ext_count, 1);
        let start = seq_desc.payload_start as usize;

        let id_member = schema.tables.members[start];
        let val_member = schema.tables.members[start + 1];
        assert!(
            vasn_ir::MemberFlags::has(id_member.flags, vasn_ir::MemberFlags::UNIQUE),
            "root key member `id` must receive MemberFlags::UNIQUE from extension {{@id}}"
        );
        assert!(vasn_ir::MemberFlags::has(
            val_member.flags,
            vasn_ir::MemberFlags::OPEN_TYPE | vasn_ir::MemberFlags::EXT_ADDITION
        ));
        assert_ne!(val_member.default_or_ioc, vasn_ir::NO_DEFAULT_OR_IOC);
        let ioc_set = schema.tables.ioc.sets[val_member.default_or_ioc as usize];
        assert_eq!(
            ioc_set.key_member_offset, -1,
            "extension OpenType at index 1 referencing root key at index 0 must have key_member_offset = -1"
        );

        // Verify outer parent struct `OuterWrap.outerTag` was NOT erroneously marked UNIQUE.
        let outer_tid = find_type_by_name(&schema, "OuterWrap");
        let outer_start = schema.tables.aper_types[outer_tid.index()].payload_start as usize;
        assert!(!vasn_ir::MemberFlags::has(
            schema.tables.members[outer_start].flags,
            vasn_ir::MemberFlags::UNIQUE
        ));
    }

    #[test]
    fn regression_audit_medium1_negative_size_bounds_rejected() {
        for bad_src in [
            "Audit-NegSize1 DEFINITIONS ::= BEGIN Bad ::= OCTET STRING (SIZE (-5..-1)) END",
            "Audit-NegSize2 DEFINITIONS ::= BEGIN Bad ::= BIT STRING (SIZE (-1..10)) END",
            "Audit-NegSize3 DEFINITIONS ::= BEGIN Bad ::= SEQUENCE (SIZE (-2)) OF BOOLEAN END",
        ] {
            let err = compile_sources(&[("neg_size.asn", bad_src)], &CompilerConfig::default())
                .expect_err("negative SIZE bound must fail with InvalidConstraint");
            assert!(
                matches!(err, SemaError::InvalidConstraint { .. }),
                "expected InvalidConstraint, got {err:?}"
            );
        }
    }

    #[test]
    fn regression_audit_medium2_duplicate_enum_identifiers_rejected() {
        for bad_src in [
            "Audit-DupEnum1 DEFINITIONS ::= BEGIN Bad ::= ENUMERATED { a(0), a(1) } END",
            "Audit-DupEnum2 DEFINITIONS ::= BEGIN Bad ::= ENUMERATED { a(0), ..., a(1) } END",
            "Audit-DupEnum3 DEFINITIONS ::= BEGIN Bad ::= ENUMERATED { ok, ..., ext(1), ext(2) } END",
        ] {
            let err = compile_sources(&[("dup_enum.asn", bad_src)], &CompilerConfig::default())
                .expect_err("duplicate ENUMERATED identifier must fail");
            assert!(
                matches!(err, SemaError::DuplicateEnumIdentifier { .. }),
                "expected DuplicateEnumIdentifier, got {err:?}"
            );
        }
    }

    #[test]
    fn regression_audit_critical2b_forwarded_env_in_constraints_and_composites() {
        // Repro A: value parameter `hi` inside forwarded primitive constraint `INTEGER (0..hi)`
        let src_a = r#"
            Audit-Crit2bA DEFINITIONS AUTOMATIC TAGS ::= BEGIN
            Inner { U } ::= SEQUENCE { x U }
            Outer { INTEGER : hi } ::= Inner { INTEGER (0..hi) }
            A ::= Outer { 7 }
            B ::= Outer { 255 }
            END
        "#;
        let schema_a =
            compile_sources(&[("crit2ba.asn", src_a)], &CompilerConfig::default()).expect("compile");
        assert_eq!(vasn_ir::IrValidator::validate(&schema_a.tables.as_view()), Ok(()));

        let resolve_x = |schema: &CompiledSchema, name: &str| {
            let mut tid = find_type_by_name(schema, name);
            while schema.tables.aper_types[tid.index()].type_kind()
                == Some(vasn_ir::TypeKind::Alias)
            {
                tid = vasn_ir::TypeId::new(schema.tables.aper_types[tid.index()].payload_start);
            }
            let seq = schema.tables.aper_types[tid.index()];
            let m = schema.tables.members[seq.payload_start as usize];
            m.type_id
        };

        let ax = resolve_x(&schema_a, "A");
        let bx = resolve_x(&schema_a, "B");
        assert_ne!(ax, bx, "Outer {{ 7 }} and Outer {{ 255 }} must not collide");
        assert_eq!(schema_a.tables.aper_types[ax.index()].range_or_ub, 8);
        assert_eq!(schema_a.tables.aper_types[ax.index()].bit_width, 3);
        assert_eq!(
            schema_a.tables.aper_types[bx.index()].regime(),
            Some(vasn_ir::AperRegime::OneOctetAligned)
        );
        assert_eq!(schema_a.tables.aper_types[bx.index()].range_or_ub, 256);

        // Repro B: type parameter `T` inside forwarded composite `SEQUENCE OF T`
        let src_b = r#"
            Audit-Crit2bB DEFINITIONS AUTOMATIC TAGS ::= BEGIN
            Inner { U } ::= SEQUENCE { x U }
            OuterSeqOf { T } ::= Inner { SEQUENCE OF T }
            A ::= OuterSeqOf { INTEGER (0..7) }
            B ::= OuterSeqOf { BOOLEAN }
            END
        "#;
        let schema_b =
            compile_sources(&[("crit2bb.asn", src_b)], &CompilerConfig::default()).expect("compile");
        assert_eq!(vasn_ir::IrValidator::validate(&schema_b.tables.as_view()), Ok(()));

        let ax_seq = resolve_x(&schema_b, "A");
        let bx_seq = resolve_x(&schema_b, "B");
        assert_ne!(ax_seq, bx_seq, "OuterSeqOf {{ INTEGER (0..7) }} and OuterSeqOf {{ BOOLEAN }} must not collide");
        let ax_elem = vasn_ir::TypeId::new(schema_b.tables.aper_types[ax_seq.index()].payload_start);
        let bx_elem = vasn_ir::TypeId::new(schema_b.tables.aper_types[bx_seq.index()].payload_start);
        assert_eq!(
            schema_b.tables.aper_types[ax_elem.index()].type_kind(),
            Some(vasn_ir::TypeKind::Integer)
        );
        assert_eq!(
            schema_b.tables.aper_types[bx_elem.index()].type_kind(),
            Some(vasn_ir::TypeKind::Boolean)
        );
    }

    #[test]
    fn sema_static_hybrid_threshold_and_path_cap_priority() {
        let src = r#"
            Storage-Hybrid-Test DEFINITIONS AUTOMATIC TAGS ::= BEGIN
            SmallList      ::= SEQUENCE (SIZE (1..8)) OF INTEGER (0..255)
            ExactBoundList ::= SEQUENCE (SIZE (1..16)) OF INTEGER (0..255)
            BigList        ::= SEQUENCE (SIZE (1..64)) OF INTEGER (0..255)
            ExtList        ::= SEQUENCE (SIZE (1..8, ...)) OF INTEGER (0..255)
            UnboundedList  ::= SEQUENCE OF INTEGER (0..255)
            ZeroBoundList  ::= SEQUENCE (SIZE (0)) OF INTEGER (0..255)
            SmallSetOf     ::= SET (SIZE (1..6)) OF INTEGER (0..255)
            END
        "#;

        let check_storage = |schema: &CompiledSchema,
                             name: &str,
                             expected_repr: vasn_ir::StorageRepr,
                             expected_cap: u16| {
            let tid = find_type_by_name(schema, name);
            let aper = schema.tables.aper_types[tid.index()];
            let uper = schema.tables.uper_types[tid.index()];
            assert_eq!(
                aper.storage(),
                Some(expected_repr),
                "APER storage mismatch for {name}"
            );
            assert_eq!(
                aper.static_cap, expected_cap,
                "APER static_cap mismatch for {name}"
            );
            assert_eq!(
                uper.storage(),
                Some(expected_repr),
                "UPER storage mismatch for {name}"
            );
            assert_eq!(
                uper.static_cap, expected_cap,
                "UPER static_cap mismatch for {name}"
            );
        };

        // Case a-e: StaticCap(16) auto-staticizes non-extensible 1 <= ub <= 16 to exact spec UB
        let cfg_thresh = CompilerConfig {
            default_storage: StoragePolicy::StaticCap(16),
            ..CompilerConfig::default()
        };
        let schema_thresh =
            compile_sources(&[("hybrid.asn", src)], &cfg_thresh).expect("compile StaticCap(16)");
        assert_eq!(
            vasn_ir::IrValidator::validate(&schema_thresh.tables.as_view()),
            Ok(())
        );
        // a) SIZE (1..8) -> StaticCapVec with exact spec UB 8 (NOT 16!)
        check_storage(&schema_thresh, "SmallList", vasn_ir::StorageRepr::StaticCapVec, 8);
        // b) SIZE (1..16) -> StaticCapVec with exact spec UB 16
        check_storage(
            &schema_thresh,
            "ExactBoundList",
            vasn_ir::StorageRepr::StaticCapVec,
            16,
        );
        // c) SIZE (1..64) > 16 -> PooledSlice(0)
        check_storage(&schema_thresh, "BigList", vasn_ir::StorageRepr::PooledSlice, 0);
        // d) SIZE (1..8, ...) extensible -> PooledSlice(0)
        check_storage(&schema_thresh, "ExtList", vasn_ir::StorageRepr::PooledSlice, 0);
        // e) unbounded SEQUENCE OF -> PooledSlice(0)
        check_storage(
            &schema_thresh,
            "UnboundedList",
            vasn_ir::StorageRepr::PooledSlice,
            0,
        );
        // Zero upper bound SIZE (0) -> PooledSlice(0)
        check_storage(
            &schema_thresh,
            "ZeroBoundList",
            vasn_ir::StorageRepr::PooledSlice,
            0,
        );
        // SET OF SIZE (1..6) <= 16 -> StaticCapVec(6)
        check_storage(
            &schema_thresh,
            "SmallSetOf",
            vasn_ir::StorageRepr::StaticCapVec,
            6,
        );

        // Case f: StaticCap(0) disables auto threshold; only explicit path_caps staticize
        let mut cfg_zero = CompilerConfig {
            default_storage: StoragePolicy::StaticCap(0),
            ..CompilerConfig::default()
        };
        cfg_zero.path_caps.insert("BigList".to_owned(), 32);
        let schema_zero =
            compile_sources(&[("hybrid.asn", src)], &cfg_zero).expect("compile StaticCap(0)");
        assert_eq!(
            vasn_ir::IrValidator::validate(&schema_zero.tables.as_view()),
            Ok(())
        );
        check_storage(&schema_zero, "BigList", vasn_ir::StorageRepr::StaticCapVec, 32);
        check_storage(&schema_zero, "SmallList", vasn_ir::StorageRepr::PooledSlice, 0);
        check_storage(
            &schema_zero,
            "ExactBoundList",
            vasn_ir::StorageRepr::PooledSlice,
            0,
        );

        // Case g: StaticCap(16) + path_caps = { "SmallList": 4 } -> manual priority > auto threshold
        let mut cfg_override = CompilerConfig {
            default_storage: StoragePolicy::StaticCap(16),
            ..CompilerConfig::default()
        };
        cfg_override.path_caps.insert("SmallList".to_owned(), 4);
        let schema_override = compile_sources(&[("hybrid.asn", src)], &cfg_override)
            .expect("compile StaticCap(16) + path_caps");
        assert_eq!(
            vasn_ir::IrValidator::validate(&schema_override.tables.as_view()),
            Ok(())
        );
        check_storage(
            &schema_override,
            "SmallList",
            vasn_ir::StorageRepr::StaticCapVec,
            4,
        );
        check_storage(
            &schema_override,
            "ExactBoundList",
            vasn_ir::StorageRepr::StaticCapVec,
            16,
        );
        check_storage(
            &schema_override,
            "BigList",
            vasn_ir::StorageRepr::PooledSlice,
            0,
        );
    }
}
