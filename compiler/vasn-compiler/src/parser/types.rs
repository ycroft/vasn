//! ITU-T X.680 (§17–§48) & X.681 (§14–§15, Annex C) type parsers.

use vasn_peg::{PegResult, cut, delimited, many0, opt, separated1};

use crate::ast::{
    AlternativeTypeLists, ComponentModifier, ComponentType, ComponentTypeLists, Constraint,
    ConstraintSpec, DefinedRef, ElementSetSpec, ElementSetSpecs, EnumItem, EnumeratedType,
    ExtensionAddition, ExtensionAdditionAlternative, NamedNumber, NamedNumberValue, NamedType,
    RestrictedStringKind, SequenceOfType, SubtypeElement, Tag, TagClass, TagMode, Type, TypeKind,
};
use crate::lexer::{Keyword, Token, TokenKind};
use crate::parser::{
    Cursor, constraints, eat_colon, eat_comma, eat_double_lbracket, eat_double_rbracket,
    eat_ellipsis, eat_kw, eat_langle, eat_lbrace, eat_lbracket, eat_lower_ident, eat_lparen,
    eat_number, eat_rbrace, eat_rbracket, eat_rparen, eat_signed_number, eat_upper_ident, params,
    parse_defined_lower_ref, parse_defined_upper_ref, parse_dot_field_path, peek_double_lbracket,
    peek_kind, peek_kw, values,
};

/// Parses an ASN.1 `Type` with zero or more stacked constraints (`Type Constraint*`, X.680 §49).
pub fn parse_type(c: &mut Cursor<'_>) -> PegResult<Type> {
    let start_pos = c.pos();
    let kind = parse_base_type(c)?;
    let constraint_list = many0(c, constraints::parse_constraint)?;
    Ok(Type {
        kind,
        constraints: constraint_list,
        span: c.span_since(start_pos),
    })
}

/// Parses an unconstrained (or `TypeWithConstraint`) base ASN.1 type.
fn parse_base_type(c: &mut Cursor<'_>) -> PegResult<TypeKind> {
    let Some(tok) = c.peek() else {
        return Err(c.expect_label("ASN.1 type"));
    };

    match &tok.kind {
        // TaggedType `[...]` or EncodingPrefixedType `[ENC:...]` (X.680 §31)
        TokenKind::LBracket if !peek_double_lbracket(c) => parse_prefixed_type(c),

        // Built-in keyword types
        TokenKind::Keyword(kw) => match *kw {
            Keyword::Boolean => {
                c.advance();
                Ok(TypeKind::Boolean)
            }
            Keyword::Integer => {
                c.advance();
                let named_numbers = if peek_kind(c, &TokenKind::LBrace) {
                    delimited(
                        c,
                        eat_lbrace,
                        |c2| separated1(c2, parse_named_number, eat_comma),
                        eat_rbrace,
                    )?
                } else {
                    Vec::new()
                };
                Ok(TypeKind::Integer { named_numbers })
            }
            Keyword::Enumerated => {
                c.advance();
                let body = cut(delimited(
                    c,
                    eat_lbrace,
                    parse_enumerations,
                    eat_rbrace,
                ))?;
                Ok(TypeKind::Enumerated(body))
            }
            Keyword::Real => {
                c.advance();
                Ok(TypeKind::Real)
            }
            Keyword::Bit => {
                c.advance();
                cut(eat_kw(c, Keyword::String))?;
                let named_bits = if peek_kind(c, &TokenKind::LBrace) {
                    delimited(
                        c,
                        eat_lbrace,
                        |c2| separated1(c2, parse_named_bit, eat_comma),
                        eat_rbrace,
                    )?
                } else {
                    Vec::new()
                };
                Ok(TypeKind::BitString { named_bits })
            }
            Keyword::Octet => {
                c.advance();
                cut(eat_kw(c, Keyword::String))?;
                Ok(TypeKind::OctetString)
            }
            Keyword::Null => {
                c.advance();
                Ok(TypeKind::Null)
            }
            Keyword::Object => {
                c.advance();
                cut(eat_kw(c, Keyword::Identifier))?;
                Ok(TypeKind::ObjectIdentifier)
            }
            Keyword::RelativeOid => {
                c.advance();
                Ok(TypeKind::RelativeOid)
            }
            Keyword::OidIri => {
                c.advance();
                Ok(TypeKind::OidIri)
            }
            Keyword::RelativeOidIri => {
                c.advance();
                Ok(TypeKind::RelativeOidIri)
            }
            Keyword::External => {
                c.advance();
                Ok(TypeKind::External)
            }
            Keyword::Embedded => {
                c.advance();
                cut(eat_kw(c, Keyword::Pdv))?;
                Ok(TypeKind::EmbeddedPdv)
            }
            Keyword::Character => {
                c.advance();
                cut(eat_kw(c, Keyword::String))?;
                Ok(TypeKind::CharacterString)
            }
            Keyword::Sequence => parse_sequence_or_sequence_of(c, false),
            Keyword::Set => parse_sequence_or_sequence_of(c, true),
            Keyword::Choice => {
                c.advance();
                let alts = cut(delimited(
                    c,
                    eat_lbrace,
                    parse_alternative_type_lists,
                    eat_rbrace,
                ))?;
                Ok(TypeKind::Choice(alts))
            }
            Keyword::Instance => {
                c.advance();
                cut(eat_kw(c, Keyword::Of))?;
                let class_ref = cut(parse_class_or_type_ref(c))?;
                Ok(TypeKind::InstanceOf { class_ref })
            }
            // Built-in useful Information Object Classes (X.681 Annex A & B)
            Keyword::TypeIdentifier | Keyword::AbstractSyntax => {
                let target = parse_class_or_type_ref(c)?;
                let actual_params = if peek_kind(c, &TokenKind::LBrace) {
                    opt(c, params::parse_actual_parameter_list)?
                } else {
                    None
                };
                if let Some(field_path) = opt(c, parse_dot_field_path)? {
                    Ok(TypeKind::ObjectClassField {
                        target,
                        params: actual_params,
                        field_path,
                    })
                } else {
                    Ok(TypeKind::Defined {
                        target,
                        params: actual_params,
                    })
                }
            }
            // Restricted character strings & useful time/descriptor types (X.680 §41, §46–§48)
            _ => {
                if let Some(rsk) = keyword_to_restricted_string(*kw) {
                    c.advance();
                    Ok(TypeKind::RestrictedString(rsk))
                } else {
                    Err(c.expect_label("ASN.1 type"))
                }
            }
        },

        // DefinedType, ParameterizedType, or ObjectClassFieldType (`CLASS.&field`)
        TokenKind::UpperIdent(_) => {
            let target = parse_defined_upper_ref(c)?;
            let actual_params = if peek_kind(c, &TokenKind::LBrace) {
                opt(c, params::parse_actual_parameter_list)?
            } else {
                None
            };
            if let Some(field_path) = opt(c, parse_dot_field_path)? {
                Ok(TypeKind::ObjectClassField {
                    target,
                    params: actual_params,
                    field_path,
                })
            } else {
                Ok(TypeKind::Defined {
                    target,
                    params: actual_params,
                })
            }
        }

        // SelectionType `id < Type` (X.680 §30) or TypeFromObject `obj.&Type` (X.681 §15)
        TokenKind::LowerIdent(_) => {
            if matches!(
                c.peek_n(1),
                Some(Token {
                    kind: TokenKind::LAngle,
                    ..
                })
            ) {
                let (identifier, _) = eat_lower_ident(c)?;
                eat_langle(c)?;
                let choice_type = cut(parse_type(c))?;
                return Ok(TypeKind::Selection {
                    identifier,
                    choice_type: Box::new(choice_type),
                });
            }
            let cp = c.checkpoint();
            let target = parse_defined_lower_ref(c)?;
            let actual_params = if peek_kind(c, &TokenKind::LBrace) {
                opt(c, params::parse_actual_parameter_list)?
            } else {
                None
            };
            if let Some(field_path) = opt(c, parse_dot_field_path)? {
                Ok(TypeKind::ObjectClassField {
                    target,
                    params: actual_params,
                    field_path,
                })
            } else {
                c.rollback(cp);
                Err(c.expect_label("ASN.1 type"))
            }
        }

        _ => Err(c.expect_label("ASN.1 type")),
    }
}

fn keyword_to_restricted_string(kw: Keyword) -> Option<RestrictedStringKind> {
    match kw {
        Keyword::NumericString => Some(RestrictedStringKind::NumericString),
        Keyword::PrintableString => Some(RestrictedStringKind::PrintableString),
        Keyword::TeletexString => Some(RestrictedStringKind::TeletexString),
        Keyword::T61String => Some(RestrictedStringKind::T61String),
        Keyword::VideotexString => Some(RestrictedStringKind::VideotexString),
        Keyword::Ia5String => Some(RestrictedStringKind::Ia5String),
        Keyword::GraphicString => Some(RestrictedStringKind::GraphicString),
        Keyword::VisibleString => Some(RestrictedStringKind::VisibleString),
        Keyword::Iso646String => Some(RestrictedStringKind::Iso646String),
        Keyword::GeneralString => Some(RestrictedStringKind::GeneralString),
        Keyword::UniversalString => Some(RestrictedStringKind::UniversalString),
        Keyword::BmpString => Some(RestrictedStringKind::BmpString),
        Keyword::Utf8String => Some(RestrictedStringKind::Utf8String),
        Keyword::ObjectDescriptor => Some(RestrictedStringKind::ObjectDescriptor),
        Keyword::UtcTime => Some(RestrictedStringKind::UtcTime),
        Keyword::GeneralizedTime => Some(RestrictedStringKind::GeneralizedTime),
        Keyword::Time => Some(RestrictedStringKind::Time),
        Keyword::Date => Some(RestrictedStringKind::Date),
        Keyword::TimeOfDay => Some(RestrictedStringKind::TimeOfDay),
        Keyword::DateTime => Some(RestrictedStringKind::DateTime),
        Keyword::Duration => Some(RestrictedStringKind::Duration),
        _ => None,
    }
}

fn parse_class_or_type_ref(c: &mut Cursor<'_>) -> PegResult<DefinedRef> {
    match c.peek() {
        Some(Token {
            kind: TokenKind::Keyword(kw @ (Keyword::TypeIdentifier | Keyword::AbstractSyntax)),
            span,
        }) => {
            let name = kw.as_str().to_owned();
            let sp = *span;
            c.advance();
            Ok(DefinedRef {
                module: None,
                name,
                span: sp,
            })
        }
        _ => parse_defined_upper_ref(c),
    }
}

/// Parses `SEQUENCE` / `SET` / `SEQUENCE OF` / `SET OF` / `TypeWithConstraint`
/// (X.680 §25–§28, §49.5).
fn parse_sequence_or_sequence_of(c: &mut Cursor<'_>, is_set: bool) -> PegResult<TypeKind> {
    c.advance(); // consume SEQUENCE or SET

    // 1. `SEQUENCE { ... }` / `SET { ... }` (including empty `SEQUENCE {}`)
    if peek_kind(c, &TokenKind::LBrace) {
        let lists = delimited(c, eat_lbrace, parse_component_type_lists, eat_rbrace)?;
        return Ok(if is_set {
            TypeKind::Set(lists)
        } else {
            TypeKind::Sequence(lists)
        });
    }

    // 2. `SEQUENCE OF [id] Type` / `SET OF [id] Type`
    if peek_kw(c, Keyword::Of) {
        eat_kw(c, Keyword::Of)?;
        let (element_name, element) = cut(parse_of_element(c))?;
        let sof = SequenceOfType {
            constraint: None,
            element_name,
            element: Box::new(element),
        };
        return Ok(if is_set {
            TypeKind::SetOf(sof)
        } else {
            TypeKind::SequenceOf(sof)
        });
    }

    // 3. `TypeWithConstraint`: `SEQUENCE (Constraint) OF ...`
    if peek_kind(c, &TokenKind::LParen) {
        let constraint = constraints::parse_constraint(c)?;
        cut(eat_kw(c, Keyword::Of))?;
        let (element_name, element) = cut(parse_of_element(c))?;
        let sof = SequenceOfType {
            constraint: Some(Box::new(constraint)),
            element_name,
            element: Box::new(element),
        };
        return Ok(if is_set {
            TypeKind::SetOf(sof)
        } else {
            TypeKind::SequenceOf(sof)
        });
    }

    // 4. `TypeWithConstraint`: `SEQUENCE SIZE (Constraint) OF ...` (bare SizeConstraint, §49.5)
    if peek_kw(c, Keyword::Size) {
        let size_start = c.pos();
        eat_kw(c, Keyword::Size)?;
        let inner = cut(constraints::parse_constraint(c))?;
        let size_span = c.span_since(size_start);
        let wrapped = Constraint {
            spec: ConstraintSpec::Subtype(ElementSetSpecs {
                root: ElementSetSpec::Element(Box::new(SubtypeElement::Size(Box::new(inner)))),
                extensible: false,
                additional: None,
                span: size_span,
            }),
            exception: None,
            span: size_span,
        };
        cut(eat_kw(c, Keyword::Of))?;
        let (element_name, element) = cut(parse_of_element(c))?;
        let sof = SequenceOfType {
            constraint: Some(Box::new(wrapped)),
            element_name,
            element: Box::new(element),
        };
        return Ok(if is_set {
            TypeKind::SetOf(sof)
        } else {
            TypeKind::SequenceOf(sof)
        });
    }

    Err(c.fatal("expected `{`, `OF`, `(`, or `SIZE` after `SEQUENCE`/`SET`"))
}

/// Parses `Type | NamedType` after `SEQUENCE [...] OF` / `SET [...] OF` (X.680 §26.1).
fn parse_of_element(c: &mut Cursor<'_>) -> PegResult<(Option<String>, Type)> {
    // Check for `NamedType` (`identifier Type`), avoiding `SelectionType` (`id < Type`) and
    // `TypeFromObject` (`obj.&Type`).
    if matches!(
        c.peek(),
        Some(Token {
            kind: TokenKind::LowerIdent(_),
            ..
        })
    ) && !matches!(
        c.peek_n(1),
        Some(Token {
            kind: TokenKind::LAngle | TokenKind::Dot,
            ..
        })
    ) {
        let cp = c.checkpoint();
        let (name, _) = eat_lower_ident(c)?;
        if let Ok(ty) = parse_type(c) {
            return Ok((Some(name), ty));
        }
        c.rollback(cp);
    }
    let ty = parse_type(c)?;
    Ok((None, ty))
}

/// Parses `ComponentTypeLists` inside `SEQUENCE { ... }` or `SET { ... }` (X.680 §25.1, §27.1).
fn parse_component_type_lists(c: &mut Cursor<'_>) -> PegResult<ComponentTypeLists> {
    // Empty `SEQUENCE {}` (364+ occurrences in 3GPP RRC)
    if peek_kind(c, &TokenKind::RBrace) {
        return Ok(ComponentTypeLists::default());
    }

    let mut lists = ComponentTypeLists::default();

    // Optional `RootComponentTypeList` before `...`
    if !peek_kind(c, &TokenKind::Ellipsis) {
        lists.root_before = separated1(c, parse_component_type, eat_comma)?;
        // Check for `, ...` extension marker
        if !matches!(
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
            return Ok(lists);
        }
        c.advance(); // ','
    }

    // `ExtensionAndException ::= "..." [ExceptionSpec]`
    eat_ellipsis(c)?;
    lists.extensible = true;
    lists.exception = opt(c, constraints::parse_exception_spec)?;

    // Optional `ExtensionAdditions`, `OptionalExtensionMarker`, and trailing `RootComponentTypeList`
    if peek_kind(c, &TokenKind::Comma) {
        // Check if immediately `, ...` (second ellipsis with no extension additions)
        if matches!(
            c.peek_n(1),
            Some(Token {
                kind: TokenKind::Ellipsis,
                ..
            })
        ) {
            c.advance(); // ','
            c.advance(); // '...'
            lists.has_second_ellipsis = true;
            if peek_kind(c, &TokenKind::Comma) {
                eat_comma(c)?;
                lists.root_after = cut(separated1(c, parse_component_type, eat_comma))?;
            }
            return Ok(lists);
        }

        // Otherwise `, ExtensionAdditionList`
        eat_comma(c)?;
        lists.extensions = cut(separated1(c, parse_extension_addition, eat_comma))?;

        // Optional `, ...` and optional `, trailing RootComponentTypeList`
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
            lists.has_second_ellipsis = true;
            if peek_kind(c, &TokenKind::Comma) {
                eat_comma(c)?;
                lists.root_after = cut(separated1(c, parse_component_type, eat_comma))?;
            }
        }
    }

    Ok(lists)
}

/// Parses `ExtensionAddition ::= ComponentType | ExtensionAdditionGroup` (X.680 §25.1).
fn parse_extension_addition(c: &mut Cursor<'_>) -> PegResult<ExtensionAddition> {
    if peek_double_lbracket(c) {
        let start_pos = c.pos();
        eat_double_lbracket(c)?;
        let version = parse_optional_version_number(c)?;
        let components = cut(separated1(c, parse_component_type, eat_comma))?;
        cut(eat_double_rbracket(c))?;
        return Ok(ExtensionAddition::Group {
            version,
            components,
            span: c.span_since(start_pos),
        });
    }
    Ok(ExtensionAddition::Component(Box::new(parse_component_type(c)?)))
}

/// Parses `VersionNumber ::= empty | number ":"` inside `[[ ... ]]` (X.680 §25.1).
fn parse_optional_version_number(
    c: &mut Cursor<'_>,
) -> PegResult<Option<crate::ast::IntLiteral>> {
    if matches!(
        (c.peek(), c.peek_n(1)),
        (
            Some(Token {
                kind: TokenKind::Number(_),
                ..
            }),
            Some(Token {
                kind: TokenKind::Colon,
                ..
            }),
        )
    ) {
        let (num, _) = eat_number(c)?;
        eat_colon(c)?;
        Ok(Some(num))
    } else {
        Ok(None)
    }
}

/// Parses `ComponentType` (X.680 §25.1):
/// `NamedType [OPTIONAL | DEFAULT Value] | COMPONENTS OF Type`.
fn parse_component_type(c: &mut Cursor<'_>) -> PegResult<ComponentType> {
    let start_pos = c.pos();
    if peek_kw(c, Keyword::Components) {
        eat_kw(c, Keyword::Components)?;
        cut(eat_kw(c, Keyword::Of))?;
        let ty = cut(parse_type(c))?;
        return Ok(ComponentType::ComponentsOf {
            ty,
            span: c.span_since(start_pos),
        });
    }

    let (name, _) = eat_lower_ident(c)?;
    let ty = cut(parse_type(c))?;
    let modifier = if peek_kw(c, Keyword::Optional) {
        eat_kw(c, Keyword::Optional)?;
        ComponentModifier::Optional
    } else if peek_kw(c, Keyword::Default) {
        eat_kw(c, Keyword::Default)?;
        let val = cut(values::parse_value(c))?;
        ComponentModifier::Default(val)
    } else {
        ComponentModifier::Required
    };

    Ok(ComponentType::Named {
        name,
        ty,
        modifier,
        span: c.span_since(start_pos),
    })
}

/// Parses `AlternativeTypeLists` inside `CHOICE { ... }` (X.680 §29.1).
fn parse_alternative_type_lists(c: &mut Cursor<'_>) -> PegResult<AlternativeTypeLists> {
    let root = separated1(c, parse_named_type, eat_comma)?;
    let mut extensible = false;
    let mut exception = None;
    let mut extensions = Vec::new();
    let mut has_second_ellipsis = false;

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
        exception = opt(c, constraints::parse_exception_spec)?;

        if peek_kind(c, &TokenKind::Comma) {
            if matches!(
                c.peek_n(1),
                Some(Token {
                    kind: TokenKind::Ellipsis,
                    ..
                })
            ) {
                c.advance();
                c.advance();
                has_second_ellipsis = true;
            } else {
                eat_comma(c)?;
                extensions = cut(separated1(c, parse_extension_addition_alt, eat_comma))?;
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
                    c.advance();
                    c.advance();
                    has_second_ellipsis = true;
                }
            }
        }
    }

    Ok(AlternativeTypeLists {
        root,
        extensible,
        exception,
        extensions,
        has_second_ellipsis,
    })
}

fn parse_extension_addition_alt(c: &mut Cursor<'_>) -> PegResult<ExtensionAdditionAlternative> {
    if peek_double_lbracket(c) {
        let start_pos = c.pos();
        eat_double_lbracket(c)?;
        let version = parse_optional_version_number(c)?;
        let alternatives = cut(separated1(c, parse_named_type, eat_comma))?;
        cut(eat_double_rbracket(c))?;
        return Ok(ExtensionAdditionAlternative::Group {
            version,
            alternatives,
            span: c.span_since(start_pos),
        });
    }
    Ok(ExtensionAdditionAlternative::Named(parse_named_type(c)?))
}

/// Parses `NamedType ::= identifier Type` (X.680 §17.5).
pub fn parse_named_type(c: &mut Cursor<'_>) -> PegResult<NamedType> {
    let start_pos = c.pos();
    let (name, _) = eat_lower_ident(c)?;
    let ty = cut(parse_type(c))?;
    Ok(NamedType {
        name,
        ty,
        span: c.span_since(start_pos),
    })
}

/// Parses `Enumerations` inside `ENUMERATED { ... }` (X.680 §20.1).
fn parse_enumerations(c: &mut Cursor<'_>) -> PegResult<EnumeratedType> {
    let root = separated1(c, parse_enum_item, eat_comma)?;
    let mut extensible = false;
    let mut exception = None;
    let mut additional = Vec::new();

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
        exception = opt(c, constraints::parse_exception_spec)?;
        if peek_kind(c, &TokenKind::Comma) {
            eat_comma(c)?;
            additional = cut(separated1(c, parse_enum_item, eat_comma))?;
        }
    }

    Ok(EnumeratedType {
        root,
        extensible,
        exception,
        additional,
    })
}

fn parse_enum_item(c: &mut Cursor<'_>) -> PegResult<EnumItem> {
    let start_pos = c.pos();
    let (name, _) = eat_lower_ident(c)?;
    let value = if peek_kind(c, &TokenKind::LParen) {
        Some(delimited(
            c,
            eat_lparen,
            parse_named_number_value,
            eat_rparen,
        )?)
    } else {
        None
    };
    Ok(EnumItem {
        name,
        value,
        span: c.span_since(start_pos),
    })
}

fn parse_named_number(c: &mut Cursor<'_>) -> PegResult<NamedNumber> {
    let start_pos = c.pos();
    let (name, _) = eat_lower_ident(c)?;
    let value = cut(delimited(
        c,
        eat_lparen,
        parse_named_number_value,
        eat_rparen,
    ))?;
    Ok(NamedNumber {
        name,
        value,
        span: c.span_since(start_pos),
    })
}

fn parse_named_bit(c: &mut Cursor<'_>) -> PegResult<NamedNumber> {
    let start_pos = c.pos();
    let (name, _) = eat_lower_ident(c)?;
    let value = cut(delimited(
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
                let (num, _) = eat_number(c2)?;
                Ok(NamedNumberValue::Literal(num))
            } else {
                Ok(NamedNumberValue::Defined(parse_defined_lower_ref(c2)?))
            }
        },
        eat_rparen,
    ))?;
    Ok(NamedNumber {
        name,
        value,
        span: c.span_since(start_pos),
    })
}

fn parse_named_number_value(c: &mut Cursor<'_>) -> PegResult<NamedNumberValue> {
    if matches!(
        c.peek(),
        Some(Token {
            kind: TokenKind::Number(_) | TokenKind::Minus,
            ..
        })
    ) {
        let (num, _) = eat_signed_number(c)?;
        Ok(NamedNumberValue::Literal(num))
    } else {
        Ok(NamedNumberValue::Defined(parse_defined_lower_ref(c)?))
    }
}

/// Parses `TaggedType` (`[class num] [IMPLICIT|EXPLICIT] Type`, X.680 §31.2) or
/// `EncodingPrefixedType` (`[ENC:...] Type`, X.680 §31.3).
fn parse_prefixed_type(c: &mut Cursor<'_>) -> PegResult<TypeKind> {
    let start_pos = c.pos();
    let cp = c.checkpoint();

    // Try standard TaggedType first: `[ [ENC:] [UNIVERSAL|APPLICATION|PRIVATE] ClassNumber ]`
    eat_lbracket(c)?;
    let encoding_ref = if matches!(
        (c.peek(), c.peek_n(1)),
        (
            Some(tok),
            Some(Token {
                kind: TokenKind::Colon,
                ..
            }),
        ) if tok.is_all_caps_ident()
    ) {
        let (enc, _) = eat_upper_ident(c)?;
        eat_colon(c)?;
        Some(enc)
    } else {
        None
    };

    let class = if peek_kw(c, Keyword::Universal) {
        eat_kw(c, Keyword::Universal)?;
        Some(TagClass::Universal)
    } else if peek_kw(c, Keyword::Application) {
        eat_kw(c, Keyword::Application)?;
        Some(TagClass::Application)
    } else if peek_kw(c, Keyword::Private) {
        eat_kw(c, Keyword::Private)?;
        Some(TagClass::Private)
    } else {
        None
    };

    let tag_num_res: PegResult<NamedNumberValue> = if matches!(
        c.peek(),
        Some(Token {
            kind: TokenKind::Number(_),
            ..
        })
    ) {
        let (n, _) = eat_number(c)?;
        Ok(NamedNumberValue::Literal(n))
    } else if matches!(
        c.peek(),
        Some(Token {
            kind: TokenKind::LowerIdent(_),
            ..
        })
    ) {
        Ok(NamedNumberValue::Defined(parse_defined_lower_ref(c)?))
    } else {
        Err(c.expect_label("tag number"))
    };

    if let Ok(number) = tag_num_res {
        if peek_kind(c, &TokenKind::RBracket) {
            eat_rbracket(c)?;
            let tag = Tag {
                encoding_ref,
                class,
                number,
                span: c.span_since(start_pos),
            };
            let mode = if peek_kw(c, Keyword::Implicit) {
                eat_kw(c, Keyword::Implicit)?;
                Some(TagMode::Implicit)
            } else if peek_kw(c, Keyword::Explicit) {
                eat_kw(c, Keyword::Explicit)?;
                Some(TagMode::Explicit)
            } else {
                None
            };
            let inner = cut(parse_type(c))?;
            return Ok(TypeKind::Tagged {
                tag,
                mode,
                inner: Box::new(inner),
            });
        }
    }

    // Fallback: EncodingPrefixedType `[ EncodingRef: instruction... ] Type`
    c.rollback(cp);
    eat_lbracket(c)?;
    let (enc_ref, _) = cut(eat_upper_ident(c))?;
    let _ = opt(c, eat_colon)?;
    let mut instruction = Vec::new();
    let mut depth = 1usize;
    while depth > 0 {
        match c.advance() {
            Some(t) if t.kind == TokenKind::LBracket => {
                depth += 1;
                instruction.push(t.clone());
            }
            Some(t) if t.kind == TokenKind::RBracket => {
                depth -= 1;
                if depth > 0 {
                    instruction.push(t.clone());
                }
            }
            Some(t) => instruction.push(t.clone()),
            None => return Err(c.fatal("unterminated `[` in encoding-prefixed type")),
        }
    }
    let inner = cut(parse_type(c))?;
    Ok(TypeKind::EncodingPrefixed {
        encoding_ref: enc_ref,
        instruction,
        inner: Box::new(inner),
    })
}
