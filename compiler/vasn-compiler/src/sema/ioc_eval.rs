//! ITU-T X.681 `CLASS ... WITH SYNTAX` compilation via [`vasn_peg::SyntaxProgram`],
//! Information Object & Object Set evaluation, and lowering into `vasn-ir`'s dual-strategy
//! Structure-of-Arrays [`vasn_ir::OwnedIocTables`].

use std::collections::{BTreeMap, HashMap, HashSet};

use vasn_ir::{
    IocDispatchKind, IocSetEntry, IocSetId, NO_CRITICALITIES, NO_DECL_RANK, NO_PRESENCE,
    OwnedDebugMeta, OwnedIocTables, PRESENCE_CONDITIONAL, PRESENCE_MANDATORY, PRESENCE_OPTIONAL,
    StrId, TypeId,
};
use vasn_peg::{ByteSpan, PegResult, SyntaxNode, SyntaxProgram, TokenCursor};

use crate::ast::{
    Assignment, DefinedRef, FieldSpecKind, ObjectClass, ObjectClassDefn, ObjectSetElement,
    ObjectSetExpr, ObjectSetSpec, RawTokenSlice, SetAssignmentBody, SyntaxTokenOrGroup, Type,
    TypeKind, Value, ValueKind, ValueOrRawObject,
};
use crate::lexer::{Token, TokenKind};
use crate::parser;
use crate::sema::IocKindStats;
use crate::sema::error::SemaError;
use crate::sema::monomorph::ParamEnv;
use crate::sema::resolver::{
    BuiltinClass, ModIdx, ResolvedSymbol, SymbolLoc, SymbolTable, eval_criticality_u8,
};

/// Canonical identity of an Information Object Class (nominal identity per X.681 §8.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ClassKey {
    /// User-defined `CLASS` assignment (after following simple class aliases `C2 ::= C1`).
    User(SymbolLoc),
    /// Built-in X.681 useful class (`TYPE-IDENTIFIER` or `ABSTRACT-SYNTAX`).
    Builtin(BuiltinClass),
}

/// Resolved classification of a single `CLASS` field (X.681 §9.5–§9.12).
#[derive(Debug, Clone)]
pub enum CompiledFieldKind {
    /// Type field `&TypeField` (§9.5) -> produces an Open Type (`§14.2`).
    TypeField {
        /// Optional `DEFAULT Type`.
        default: Option<Type>,
    },
    /// Fixed-type value field `&val Type [UNIQUE]` (§9.6) -> concrete type (`§14.3`).
    FixedTypeValue {
        /// Governing ASN.1 type.
        governor: Type,
        /// Whether `UNIQUE` is declared (§9.7).
        unique: bool,
        /// Optional `DEFAULT Value`.
        default: Option<Value>,
    },
    /// Fixed-type value set field `&ValSet Type` (§9.9) -> concrete type (`§14.3`).
    FixedTypeValueSet {
        /// Governing ASN.1 type.
        governor: Type,
        /// Optional `DEFAULT` raw braced value set.
        default: Option<RawTokenSlice>,
    },
    /// Variable-type value field `&val &TypeField` (§9.8) -> Open Type (`§14.4`).
    VariableTypeValue {
        /// Referenced type field path.
        field_path: Vec<String>,
        /// Optional `DEFAULT Value`.
        default: Option<Value>,
    },
    /// Variable-type value set field `&ValSet &TypeField` (§9.10) -> Open Type (`§14.4`).
    VariableTypeValueSet {
        /// Referenced type field path.
        field_path: Vec<String>,
        /// Optional `DEFAULT` raw braced value set.
        default: Option<RawTokenSlice>,
    },
    /// Object link field `&obj CLASS` (§9.11).
    ObjectLink {
        /// Governing target class.
        class_key: ClassKey,
    },
    /// Object set link field `&ObjSet CLASS` (§9.12).
    ObjectSetLink {
        /// Governing target class.
        class_key: ClassKey,
    },
}

/// One compiled field descriptor inside a [`CompiledClass`].
#[derive(Debug, Clone)]
pub struct CompiledClassField {
    /// Field name including leading `&`.
    pub name: String,
    /// `true` if `&Upper...`, `false` if `&lower...`.
    pub is_upper: bool,
    /// Whether `OPTIONAL` was specified.
    pub optional: bool,
    /// Resolved field category and governor/default info.
    pub kind: CompiledFieldKind,
}

impl CompiledClassField {
    /// Returns `true` if this field has a `DEFAULT` setting.
    pub fn has_default(&self) -> bool {
        match &self.kind {
            CompiledFieldKind::TypeField { default } => default.is_some(),
            CompiledFieldKind::FixedTypeValue { default, .. }
            | CompiledFieldKind::VariableTypeValue { default, .. } => default.is_some(),
            CompiledFieldKind::FixedTypeValueSet { default, .. }
            | CompiledFieldKind::VariableTypeValueSet { default, .. } => default.is_some(),
            CompiledFieldKind::ObjectLink { .. } | CompiledFieldKind::ObjectSetLink { .. } => false,
        }
    }

    /// Returns `true` if referencing `CLASS.&field` yields an Open Type (X.681 §14.2, §14.4).
    pub fn is_open_type(&self) -> bool {
        matches!(
            self.kind,
            CompiledFieldKind::TypeField { .. }
                | CompiledFieldKind::VariableTypeValue { .. }
                | CompiledFieldKind::VariableTypeValueSet { .. }
        )
    }
}

/// Compiled X.681 Information Object Class with its optional [`vasn_peg::SyntaxProgram`].
#[derive(Debug, Clone)]
pub struct CompiledClass {
    /// Canonical class identity.
    pub key: ClassKey,
    /// Class name.
    pub name: String,
    /// Defining module index (`None` for built-in useful classes).
    pub mod_idx: Option<ModIdx>,
    /// Ordered class fields.
    pub fields: Vec<CompiledClassField>,
    /// Field name -> index into `fields`.
    pub field_by_name: HashMap<String, usize>,
    /// Index of the `UNIQUE` key field, if any.
    pub unique_field: Option<usize>,
    /// Compiled `WITH SYNTAX` dynamic PEG matcher (`None` => `DefaultSyntax`).
    pub syntax_program: Option<SyntaxProgram>,
}

/// Parsed setting of a single field inside an Information Object.
#[derive(Debug, Clone)]
pub enum FieldSetting {
    /// Type setting (`&Value`, `&InitiatingMessage`, etc.).
    Type(Type),
    /// Value setting (`&id`, `&criticality`, `&presence`, etc.).
    Value(Value),
    /// Raw braced setting (value set, inline object, or object set).
    Raw(RawTokenSlice),
}

/// A field setting paired with the module/environment in which its AST must be resolved.
#[derive(Debug, Clone)]
pub struct ScopedFieldSetting {
    /// Module index where this setting's AST was written (object's module, or class's module for `DEFAULT`).
    pub mod_idx: ModIdx,
    /// Parameter environment active when the setting was written.
    pub env: ParamEnv,
    /// Parsed setting value/type.
    pub setting: FieldSetting,
}

/// Evaluated X.681 Information Object (map from `&fieldName` -> [`ScopedFieldSetting`]).
#[derive(Debug, Clone)]
pub struct ResolvedObject {
    /// Governing class identity.
    pub class_key: ClassKey,
    /// Defining module index.
    pub mod_idx: ModIdx,
    /// Populated field settings (including materialized `DEFAULT` values from the `CLASS`).
    pub fields: BTreeMap<String, ScopedFieldSetting>,
}

/// Flattened, evaluated X.681 Information Object Set.
#[derive(Debug, Clone)]
pub struct ResolvedObjectSet {
    /// Human-readable set name for `DebugMeta` (e.g. `"S1SetupRequestIEs"`).
    pub canonical_name: String,
    /// Deterministic cache key for deduplication across Open Type dispatch tables.
    pub canonical_key: String,
    /// Governing class identity.
    pub class_key: ClassKey,
    /// Flattened list of objects (root + extensions).
    pub objects: Vec<ResolvedObject>,
    /// Whether `...` extensibility applies (X.681 §12.3, §12.5).
    pub extensible: bool,
}

/// Row ready to be emitted into `vasn-ir`'s SoA [`OwnedIocTables`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IocDispatchRow {
    /// Evaluated integer `UNIQUE` key (e.g. `ProcedureCode`, `ProtocolIE-ID`).
    pub key: i64,
    /// Concrete lowered open-type target [`TypeId`].
    pub target_type: TypeId,
    /// Optional criticality enum value (`0 = reject`, `1 = ignore`, `2 = notify`).
    pub criticality: Option<u8>,
    /// Optional 3GPP `&presence` value (`0 = mandatory`, `1 = optional`, `2 = conditional`).
    pub presence: Option<u8>,
    /// 0-based ASN.1 object-set declaration order (3GPP TS 36.413 §9.3.0 / TS 38.413 §9.4.0).
    pub decl_rank: u16,
    /// Optional ASN.1 constant identifier used as the key (e.g. `"id-MME-UE-S1AP-ID"`).
    pub key_name: Option<String>,
}

/// Cache key identifying an already-emitted [`IocSetId`] in [`OwnedIocTables`].
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct EmittedIocKey {
    /// Canonical key of the [`ResolvedObjectSet`].
    pub object_set_key: String,
    /// Key field name (e.g. `"&id"`, `"&procedureCode"`).
    pub key_field: String,
    /// Target type field name (e.g. `"&Value"`, `"&InitiatingMessage"`, `"&SuccessfulOutcome"`).
    pub value_field: String,
    /// Relative member offset from referencing Open Type member to key sibling member.
    pub key_member_offset: i16,
}

/// Registry compiling X.681 `CLASS`es, evaluating Object Sets, and emitting SoA IOC tables.
#[derive(Debug, Default)]
pub struct IocRegistry {
    classes: HashMap<ClassKey, CompiledClass>,
    named_objects: HashMap<SymbolLoc, ResolvedObject>,
    named_sets: HashMap<SymbolLoc, ResolvedObjectSet>,
    emitted_sets: HashMap<EmittedIocKey, IocSetId>,
}

impl IocRegistry {
    /// Creates an empty IOC registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Resolves an `ObjectClassAssignment` location through any simple class aliases `C2 ::= C1`.
    pub fn resolve_class_key(
        &self,
        symtab: &SymbolTable<'_>,
        mut loc: SymbolLoc,
    ) -> Result<ClassKey, SemaError> {
        let mut visited = HashSet::new();
        loop {
            if !visited.insert(loc) {
                return Err(SemaError::InvalidWithSyntax {
                    module: symtab.module(loc.mod_idx).name.clone(),
                    class_name: crate::sema::resolver::assignment_name(symtab.assignment(loc))
                        .to_owned(),
                    message: "cyclic CLASS alias definition".to_owned(),
                });
            }
            match symtab.assignment(loc) {
                Assignment::ObjectClass(oc) => match &oc.class {
                    ObjectClass::Defn(_) => return Ok(ClassKey::User(loc)),
                    ObjectClass::Defined { target, .. } => {
                        match symtab.resolve(loc.mod_idx, target, &oc.name)? {
                            ResolvedSymbol::BuiltinClass(bc) => return Ok(ClassKey::Builtin(bc)),
                            ResolvedSymbol::Assignment(next) => loc = next,
                        }
                    }
                },
                Assignment::Type(ta) => {
                    // Phase 1 parses simple `C2 ::= C1` as Assignment::Type(Defined).
                    if let TypeKind::Defined {
                        target,
                        params: None,
                    } = &ta.ty.kind
                    {
                        match symtab.resolve(loc.mod_idx, target, &ta.name)? {
                            ResolvedSymbol::BuiltinClass(bc) => return Ok(ClassKey::Builtin(bc)),
                            ResolvedSymbol::Assignment(next) => loc = next,
                        }
                    } else {
                        return Err(SemaError::InvalidWithSyntax {
                            module: symtab.module(loc.mod_idx).name.clone(),
                            class_name: ta.name.clone(),
                            message: "symbol is a Type, not an Information Object Class".to_owned(),
                        });
                    }
                }
                _ => {
                    return Err(SemaError::InvalidWithSyntax {
                        module: symtab.module(loc.mod_idx).name.clone(),
                        class_name: crate::sema::resolver::assignment_name(symtab.assignment(loc))
                            .to_owned(),
                        message: "symbol is not an Information Object Class".to_owned(),
                    });
                }
            }
        }
    }

    /// Compiles (if not already cached) and returns a reference to the [`CompiledClass`] for `key`.
    pub fn get_or_compile_class(
        &mut self,
        symtab: &SymbolTable<'_>,
        key: ClassKey,
    ) -> Result<&CompiledClass, SemaError> {
        if !self.classes.contains_key(&key) {
            let compiled = match key {
                ClassKey::Builtin(bc) => build_builtin_class(bc)?,
                ClassKey::User(loc) => self.compile_user_class(symtab, loc)?,
            };
            self.classes.insert(key, compiled);
        }
        Ok(self.classes.get(&key).expect("class just inserted"))
    }

    fn compile_user_class(
        &mut self,
        symtab: &SymbolTable<'_>,
        loc: SymbolLoc,
    ) -> Result<CompiledClass, SemaError> {
        let Assignment::ObjectClass(oc) = symtab.assignment(loc) else {
            return Err(SemaError::InvalidWithSyntax {
                module: symtab.module(loc.mod_idx).name.clone(),
                class_name: "<unknown>".to_owned(),
                message: "expected ObjectClass assignment".to_owned(),
            });
        };
        let ObjectClass::Defn(defn) = &oc.class else {
            return Err(SemaError::InvalidWithSyntax {
                module: symtab.module(loc.mod_idx).name.clone(),
                class_name: oc.name.clone(),
                message: "expected inline CLASS definition".to_owned(),
            });
        };

        let mod_name = symtab.module(loc.mod_idx).name.clone();
        let mut fields = Vec::with_capacity(defn.fields.len());
        let mut field_by_name = HashMap::with_capacity(defn.fields.len());
        let mut unique_field = None;

        for (idx, fs) in defn.fields.iter().enumerate() {
            if field_by_name.insert(fs.name.clone(), idx).is_some() {
                return Err(SemaError::InvalidWithSyntax {
                    module: mod_name,
                    class_name: oc.name.clone(),
                    message: format!("duplicate CLASS field '{}'", fs.name),
                });
            }

            let (optional, kind) = match &fs.kind {
                FieldSpecKind::TypeField { optional, default } => (
                    *optional,
                    CompiledFieldKind::TypeField {
                        default: default.clone(),
                    },
                ),
                FieldSpecKind::GovernedField {
                    governor,
                    unique,
                    optional,
                    default,
                } => {
                    // Phase 2 disambiguation: check if governor resolves to a CLASS (link field)
                    // or a Type (fixed-type value / value-set field) (X.681 §9.6–§9.12).
                    let gov_class = self.try_resolve_type_as_class(symtab, loc.mod_idx, governor)?;
                    if let Some(target_class) = gov_class {
                        if fs.is_upper {
                            (*optional, CompiledFieldKind::ObjectSetLink { class_key: target_class })
                        } else {
                            (*optional, CompiledFieldKind::ObjectLink { class_key: target_class })
                        }
                    } else if fs.is_upper {
                        let raw_def = match default {
                            Some(ValueOrRawObject::RawBraced(r)) => Some(r.clone()),
                            _ => None,
                        };
                        (
                            *optional,
                            CompiledFieldKind::FixedTypeValueSet {
                                governor: governor.clone(),
                                default: raw_def,
                            },
                        )
                    } else {
                        if *unique {
                            unique_field = Some(idx);
                        }
                        let val_def = match default {
                            Some(ValueOrRawObject::Value(v)) => Some(v.clone()),
                            _ => None,
                        };
                        (
                            *optional,
                            CompiledFieldKind::FixedTypeValue {
                                governor: governor.clone(),
                                unique: *unique,
                                default: val_def,
                            },
                        )
                    }
                }
                FieldSpecKind::VariableField {
                    field_path,
                    optional,
                    default,
                } => {
                    if fs.is_upper {
                        let raw_def = match default {
                            Some(ValueOrRawObject::RawBraced(r)) => Some(r.clone()),
                            _ => None,
                        };
                        (
                            *optional,
                            CompiledFieldKind::VariableTypeValueSet {
                                field_path: field_path.clone(),
                                default: raw_def,
                            },
                        )
                    } else {
                        let val_def = match default {
                            Some(ValueOrRawObject::Value(v)) => Some(v.clone()),
                            _ => None,
                        };
                        (
                            *optional,
                            CompiledFieldKind::VariableTypeValue {
                                field_path: field_path.clone(),
                                default: val_def,
                            },
                        )
                    }
                }
            };

            fields.push(CompiledClassField {
                name: fs.name.clone(),
                is_upper: fs.is_upper,
                optional,
                kind,
            });
        }

        let syntax_program = if let Some(syntax_ast) = &defn.with_syntax {
            Some(compile_with_syntax_program(
                &mod_name,
                &oc.name,
                defn,
                &field_by_name,
                syntax_ast,
            )?)
        } else {
            None
        };

        Ok(CompiledClass {
            key: ClassKey::User(loc),
            name: oc.name.clone(),
            mod_idx: Some(loc.mod_idx),
            fields,
            field_by_name,
            unique_field,
            syntax_program,
        })
    }

    fn try_resolve_type_as_class(
        &self,
        symtab: &SymbolTable<'_>,
        mod_idx: ModIdx,
        ty: &Type,
    ) -> Result<Option<ClassKey>, SemaError> {
        let TypeKind::Defined {
            target,
            params: None,
        } = &ty.kind
        else {
            return Ok(None);
        };
        let Ok(sym) = symtab.resolve(mod_idx, target, &target.name) else {
            return Ok(None);
        };
        match sym {
            ResolvedSymbol::BuiltinClass(bc) => Ok(Some(ClassKey::Builtin(bc))),
            ResolvedSymbol::Assignment(loc) => match symtab.assignment(loc) {
                Assignment::ObjectClass(_) => Ok(Some(self.resolve_class_key(symtab, loc)?)),
                _ => Ok(None),
            },
        }
    }

    /// Evaluates a named `ObjectAssignment` (cached by [`SymbolLoc`]).
    pub fn eval_named_object(
        &mut self,
        symtab: &SymbolTable<'_>,
        from_mod: ModIdx,
        expected_class: ClassKey,
        target: &DefinedRef,
        context: &str,
    ) -> Result<ResolvedObject, SemaError> {
        let ResolvedSymbol::Assignment(loc) = symtab.resolve(from_mod, target, context)? else {
            return Err(SemaError::ObjectSyntaxError {
                module: symtab.module(from_mod).name.clone(),
                class_name: format!("{expected_class:?}"),
                context: context.to_owned(),
                message: format!("'{}' is not an Information Object", target.name),
            });
        };
        if let Some(cached) = self.named_objects.get(&loc) {
            return Ok(cached.clone());
        }
        let Assignment::ValueOrObject(vo) = symtab.assignment(loc) else {
            return Err(SemaError::ObjectSyntaxError {
                module: symtab.module(from_mod).name.clone(),
                class_name: format!("{expected_class:?}"),
                context: context.to_owned(),
                message: format!("'{}' is not an Information Object assignment", target.name),
            });
        };

        let empty_env = ParamEnv::new();
        let resolved = match &vo.value {
            ValueOrRawObject::RawBraced(raw) => self.parse_inline_object(
                symtab,
                loc.mod_idx,
                &empty_env,
                expected_class,
                raw,
                &vo.name,
            )?,
            ValueOrRawObject::Value(Value {
                kind:
                    ValueKind::Defined {
                        target: inner_ref,
                        params: None,
                        field_path,
                    },
                ..
            }) if field_path.is_empty() => {
                self.eval_named_object(symtab, loc.mod_idx, expected_class, inner_ref, &vo.name)?
            }
            other => {
                return Err(SemaError::ObjectSyntaxError {
                    module: symtab.module(loc.mod_idx).name.clone(),
                    class_name: format!("{expected_class:?}"),
                    context: vo.name.clone(),
                    message: format!("expected braced Information Object body, found {other:?}"),
                });
            }
        };

        self.named_objects.insert(loc, resolved.clone());
        Ok(resolved)
    }

    /// Parses an inline `{ ... }` Information Object body (`RawTokenSlice`) using the class's
    /// compiled [`vasn_peg::SyntaxProgram`] (or `DefaultSyntax` when `WITH SYNTAX` is omitted).
    pub fn parse_inline_object(
        &mut self,
        symtab: &SymbolTable<'_>,
        mod_idx: ModIdx,
        env: &ParamEnv,
        class_key: ClassKey,
        raw: &RawTokenSlice,
        context: &str,
    ) -> Result<ResolvedObject, SemaError> {
        let class = self.get_or_compile_class(symtab, class_key)?.clone();
        let mod_name = symtab.module(mod_idx).name.clone();
        let eof = ByteSpan::empty(raw.span.end);
        let mut cursor = TokenCursor::new(&raw.tokens, eof);

        let parsed_bindings: Vec<(u16, FieldSetting)> = if let Some(prog) = &class.syntax_program {
            prog.execute(
                &mut cursor,
                |tok: &Token, lit: &str| match_syntax_literal(tok, lit),
                |c, field_idx| parse_field_setting(c, &class.fields[field_idx as usize]),
            )
            .map_err(|err| SemaError::ObjectSyntaxError {
                module: mod_name.clone(),
                class_name: class.name.clone(),
                context: context.to_owned(),
                message: err
                    .message
                    .unwrap_or_else(|| format!("WITH SYNTAX mismatch at token {}", err.token_pos)),
            })?
        } else {
            parse_default_syntax_object(&mut cursor, &class).map_err(|msg| {
                SemaError::ObjectSyntaxError {
                    module: mod_name.clone(),
                    class_name: class.name.clone(),
                    context: context.to_owned(),
                    message: msg,
                }
            })?
        };

        let mut fields = BTreeMap::new();
        for (field_idx, setting) in parsed_bindings {
            let fname = class.fields[field_idx as usize].name.clone();
            fields.insert(
                fname,
                ScopedFieldSetting {
                    mod_idx,
                    env: env.clone(),
                    setting,
                },
            );
        }

        // Materialize CLASS `DEFAULT` values and enforce mandatory fields (X.681 §10.11, §11.5).
        let class_mod = class.mod_idx.unwrap_or(mod_idx);
        for f in &class.fields {
            if fields.contains_key(&f.name) {
                continue;
            }
            match &f.kind {
                CompiledFieldKind::TypeField {
                    default: Some(def_ty),
                } => {
                    fields.insert(
                        f.name.clone(),
                        ScopedFieldSetting {
                            mod_idx: class_mod,
                            env: ParamEnv::new(),
                            setting: FieldSetting::Type(def_ty.clone()),
                        },
                    );
                }
                CompiledFieldKind::FixedTypeValue {
                    default: Some(def_val),
                    ..
                }
                | CompiledFieldKind::VariableTypeValue {
                    default: Some(def_val),
                    ..
                } => {
                    fields.insert(
                        f.name.clone(),
                        ScopedFieldSetting {
                            mod_idx: class_mod,
                            env: ParamEnv::new(),
                            setting: FieldSetting::Value(def_val.clone()),
                        },
                    );
                }
                CompiledFieldKind::FixedTypeValueSet {
                    default: Some(def_raw),
                    ..
                }
                | CompiledFieldKind::VariableTypeValueSet {
                    default: Some(def_raw),
                    ..
                } => {
                    fields.insert(
                        f.name.clone(),
                        ScopedFieldSetting {
                            mod_idx: class_mod,
                            env: ParamEnv::new(),
                            setting: FieldSetting::Raw(def_raw.clone()),
                        },
                    );
                }
                _ if f.optional => {}
                _ => {
                    return Err(SemaError::ObjectSyntaxError {
                        module: mod_name,
                        class_name: class.name.clone(),
                        context: context.to_owned(),
                        message: format!("missing mandatory CLASS field '{}'", f.name),
                    });
                }
            }
        }

        Ok(ResolvedObject {
            class_key,
            mod_idx,
            fields,
        })
    }

    /// Evaluates a named `ObjectSetAssignment` (cached by [`SymbolLoc`]).
    pub fn eval_named_object_set(
        &mut self,
        symtab: &SymbolTable<'_>,
        from_mod: ModIdx,
        expected_class: ClassKey,
        target: &DefinedRef,
        context: &str,
    ) -> Result<ResolvedObjectSet, SemaError> {
        let ResolvedSymbol::Assignment(loc) = symtab.resolve(from_mod, target, context)? else {
            return Err(SemaError::ObjectSyntaxError {
                module: symtab.module(from_mod).name.clone(),
                class_name: format!("{expected_class:?}"),
                context: context.to_owned(),
                message: format!("'{}' is not an Object Set", target.name),
            });
        };
        if let Some(cached) = self.named_sets.get(&loc) {
            return Ok(cached.clone());
        }

        let Assignment::ValueSetOrObjectSet(sa) = symtab.assignment(loc) else {
            return Err(SemaError::ObjectSyntaxError {
                module: symtab.module(from_mod).name.clone(),
                class_name: format!("{expected_class:?}"),
                context: context.to_owned(),
                message: format!("'{}' is not an Object Set assignment", target.name),
            });
        };

        let empty_env = ParamEnv::new();
        let mut resolved = match &sa.body {
            SetAssignmentBody::ObjectSet { spec, .. } => self.eval_object_set_spec(
                symtab,
                loc.mod_idx,
                &empty_env,
                expected_class,
                spec,
                &sa.name,
            )?,
            SetAssignmentBody::ValueSet { raw, .. } => self.eval_object_set_raw(
                symtab,
                loc.mod_idx,
                &empty_env,
                expected_class,
                raw,
                &sa.name,
            )?,
        };
        resolved.canonical_name = sa.name.clone();
        resolved.canonical_key = format!("{}::{}", symtab.module(loc.mod_idx).name, sa.name);

        self.named_sets.insert(loc, resolved.clone());
        Ok(resolved)
    }

    /// Parses a raw braced token slice as an `ObjectSetSpec` and evaluates it.
    pub fn eval_object_set_raw(
        &mut self,
        symtab: &SymbolTable<'_>,
        mod_idx: ModIdx,
        env: &ParamEnv,
        class_key: ClassKey,
        raw: &RawTokenSlice,
        context: &str,
    ) -> Result<ResolvedObjectSet, SemaError> {
        let eof = ByteSpan::empty(raw.span.end);
        let mut cursor = TokenCursor::new(&raw.tokens, eof);
        let spec = parser::ioc::parse_object_set_spec(&mut cursor).map_err(|err| {
            SemaError::ObjectSyntaxError {
                module: symtab.module(mod_idx).name.clone(),
                class_name: format!("{class_key:?}"),
                context: context.to_owned(),
                message: err
                    .message
                    .unwrap_or_else(|| "invalid ObjectSet syntax".to_owned()),
            }
        })?;
        self.eval_object_set_spec(symtab, mod_idx, env, class_key, &spec, context)
    }

    /// Evaluates an [`ObjectSetSpec`] into a flattened [`ResolvedObjectSet`], propagating
    /// extensibility across unions/references per X.681 §12.3–§12.5.
    pub fn eval_object_set_spec(
        &mut self,
        symtab: &SymbolTable<'_>,
        mod_idx: ModIdx,
        env: &ParamEnv,
        class_key: ClassKey,
        spec: &ObjectSetSpec,
        context: &str,
    ) -> Result<ResolvedObjectSet, SemaError> {
        // Fast path: single reference `{ S1SetupRequestIEs }` or `{ IEsSetParam }` (no extra `...`)
        if !spec.extensible && spec.additional.is_none() {
            if let Some(ObjectSetExpr::Element(ObjectSetElement::Defined {
                target,
                params: None,
                field_path,
                ..
            })) = &spec.root
            {
                if field_path.is_empty() {
                    if target.module.is_none() {
                        if let Some(crate::sema::monomorph::ResolvedParam::ObjectSet(os)) =
                            env.get(&target.name)
                        {
                            return Ok(os.clone());
                        }
                    }
                    if let Ok(ResolvedSymbol::Assignment(loc)) =
                        symtab.resolve(mod_idx, target, context)
                    {
                        if matches!(symtab.assignment(loc), Assignment::ValueSetOrObjectSet(_)) {
                            return self.eval_named_object_set(
                                symtab,
                                mod_idx,
                                class_key,
                                target,
                                context,
                            );
                        }
                    }
                }
            }
        }

        let mut objects = Vec::new();
        let mut extensible = spec.extensible;

        if let Some(root) = &spec.root {
            let (root_objs, root_ext) =
                self.eval_object_set_expr(symtab, mod_idx, env, class_key, root, context)?;
            objects.extend(root_objs);
            extensible |= root_ext;
        }

        if let Some(add) = &spec.additional {
            let (add_objs, add_ext) =
                self.eval_object_set_expr(symtab, mod_idx, env, class_key, add, context)?;
            objects.extend(add_objs);
            extensible |= add_ext;
        }

        let canonical_key = format!(
            "inline::{}::{}:{:?}:{extensible}:{}",
            symtab.module(mod_idx).name,
            context,
            spec.span,
            objects.len()
        );
        Ok(ResolvedObjectSet {
            canonical_name: context.to_owned(),
            canonical_key,
            class_key,
            objects,
            extensible,
        })
    }

    fn eval_object_set_expr(
        &mut self,
        symtab: &SymbolTable<'_>,
        mod_idx: ModIdx,
        env: &ParamEnv,
        class_key: ClassKey,
        expr: &ObjectSetExpr,
        context: &str,
    ) -> Result<(Vec<ResolvedObject>, bool), SemaError> {
        match expr {
            ObjectSetExpr::Union(items) => {
                let mut objs = Vec::new();
                let mut ext = false;
                for item in items {
                    let (o, e) =
                        self.eval_object_set_expr(symtab, mod_idx, env, class_key, item, context)?;
                    objs.extend(o);
                    ext |= e;
                }
                Ok((objs, ext))
            }
            ObjectSetExpr::Intersection(items) => {
                // Keep all objects from the first operand whose unique key also appears in the rest.
                let mut iter = items.iter();
                let Some(first) = iter.next() else {
                    return Ok((Vec::new(), false));
                };
                let (mut objs, mut ext) =
                    self.eval_object_set_expr(symtab, mod_idx, env, class_key, first, context)?;
                let class = self.get_or_compile_class(symtab, class_key)?.clone();
                let unique_name = class.unique_field.map(|i| class.fields[i].name.clone());

                for next in iter {
                    let (other_objs, other_ext) =
                        self.eval_object_set_expr(symtab, mod_idx, env, class_key, next, context)?;
                    ext |= other_ext;
                    if let Some(uname) = &unique_name {
                        let other_keys: HashSet<i128> = other_objs
                            .iter()
                            .filter_map(|o| eval_obj_int_field(symtab, o, uname))
                            .collect();
                        objs.retain(|o| {
                            eval_obj_int_field(symtab, o, uname)
                                .is_some_and(|k| other_keys.contains(&k))
                        });
                    }
                }
                Ok((objs, ext))
            }
            ObjectSetExpr::Except { base, excluded } => {
                let (mut objs, mut ext) =
                    self.eval_object_set_expr(symtab, mod_idx, env, class_key, base, context)?;
                let (excl_objs, excl_ext) =
                    self.eval_object_set_expr(symtab, mod_idx, env, class_key, excluded, context)?;
                ext |= excl_ext;
                let class = self.get_or_compile_class(symtab, class_key)?.clone();
                if let Some(uidx) = class.unique_field {
                    let uname = &class.fields[uidx].name;
                    let excl_keys: HashSet<i128> = excl_objs
                        .iter()
                        .filter_map(|o| eval_obj_int_field(symtab, o, uname))
                        .collect();
                    objs.retain(|o| {
                        eval_obj_int_field(symtab, o, uname)
                            .is_none_or(|k| !excl_keys.contains(&k))
                    });
                }
                Ok((objs, ext))
            }
            ObjectSetExpr::Element(elem) => match elem {
                ObjectSetElement::InlineObject(raw) => {
                    let obj =
                        self.parse_inline_object(symtab, mod_idx, env, class_key, raw, context)?;
                    Ok((vec![obj], false))
                }
                ObjectSetElement::Parenthesized(inner) => {
                    self.eval_object_set_expr(symtab, mod_idx, env, class_key, inner, context)
                }
                ObjectSetElement::Defined {
                    target,
                    params: None,
                    field_path,
                    ..
                } if field_path.is_empty() => {
                    // Check ParamEnv first (X.683 dummy object or object set).
                    if target.module.is_none() {
                        if let Some(bound) = env.get(&target.name) {
                            return match bound {
                                crate::sema::monomorph::ResolvedParam::ObjectSet(os) => {
                                    Ok((os.objects.clone(), os.extensible))
                                }
                                crate::sema::monomorph::ResolvedParam::Object(obj) => {
                                    Ok((vec![obj.clone()], false))
                                }
                                _ => Err(SemaError::ObjectSyntaxError {
                                    module: symtab.module(mod_idx).name.clone(),
                                    class_name: format!("{class_key:?}"),
                                    context: context.to_owned(),
                                    message: format!(
                                        "parameter '{}' is not an Object or ObjectSet",
                                        target.name
                                    ),
                                }),
                            };
                        }
                    }

                    let ResolvedSymbol::Assignment(loc) =
                        symtab.resolve(mod_idx, target, context)?
                    else {
                        return Err(SemaError::ObjectSyntaxError {
                            module: symtab.module(mod_idx).name.clone(),
                            class_name: format!("{class_key:?}"),
                            context: context.to_owned(),
                            message: format!("'{}' is a CLASS, not an Object/ObjectSet", target.name),
                        });
                    };

                    match symtab.assignment(loc) {
                        Assignment::ValueOrObject(_) => {
                            let obj = self.eval_named_object(
                                symtab,
                                mod_idx,
                                class_key,
                                target,
                                context,
                            )?;
                            Ok((vec![obj], false))
                        }
                        Assignment::ValueSetOrObjectSet(_) => {
                            let os = self.eval_named_object_set(
                                symtab,
                                mod_idx,
                                class_key,
                                target,
                                context,
                            )?;
                            Ok((os.objects, os.extensible))
                        }
                        _ => Err(SemaError::ObjectSyntaxError {
                            module: symtab.module(mod_idx).name.clone(),
                            class_name: format!("{class_key:?}"),
                            context: context.to_owned(),
                            message: format!(
                                "'{}' is neither an Information Object nor an Object Set",
                                target.name
                            ),
                        }),
                    }
                }
                ObjectSetElement::Defined { target, .. } => Err(SemaError::ObjectSyntaxError {
                    module: symtab.module(mod_idx).name.clone(),
                    class_name: format!("{class_key:?}"),
                    context: context.to_owned(),
                    message: format!(
                        "unsupported parameterized/link ObjectSetElement '{}'",
                        target.name
                    ),
                }),
            },
        }
    }

    /// Looks up a previously emitted [`IocSetId`] for `key`.
    pub fn find_emitted(&self, key: &EmittedIocKey) -> Option<IocSetId> {
        self.emitted_sets.get(key).copied()
    }

    /// Emits a dual-strategy SoA [`IocSetEntry`] into `ioc_tables` (and optional `debug_meta`),
    /// selecting `Empty`, `DenseLut`, `SimdSoaU16`, or `SortedI64` automatically.
    #[allow(clippy::too_many_arguments)]
    pub fn emit_ioc_table(
        &mut self,
        emit_key: EmittedIocKey,
        debug_name: &str,
        extensible: bool,
        mut rows: Vec<IocDispatchRow>,
        ioc_tables: &mut OwnedIocTables,
        mut debug_meta: Option<&mut OwnedDebugMeta>,
        stats: &mut IocKindStats,
    ) -> Result<IocSetId, SemaError> {
        if let Some(&existing) = self.emitted_sets.get(&emit_key) {
            return Ok(existing);
        }

        // Sort ascending by key and enforce X.681 §9.7 uniqueness.
        rows.sort_by_key(|r| r.key);
        let mut deduped: Vec<IocDispatchRow> = Vec::with_capacity(rows.len());
        for row in rows {
            if let Some(prev) = deduped.last() {
                if prev.key == row.key {
                    if prev.target_type == row.target_type {
                        continue; // Identical object reached via diamond set union.
                    }
                    return Err(SemaError::DuplicateUniqueKey {
                        object_set: debug_name.to_owned(),
                        key: row.key,
                    });
                }
            }
            deduped.push(row);
        }

        let has_crits = !deduped.is_empty() && deduped.iter().all(|r| r.criticality.is_some());
        let set_id = IocSetId::new(ioc_tables.sets.len() as u32);
        let ext_u8 = u8::from(extensible);
        let key_member_offset = emit_key.key_member_offset;

        let entry = if deduped.is_empty() {
            stats.empty += 1;
            IocSetEntry {
                kind: IocDispatchKind::Empty.as_u8(),
                extensible: ext_u8,
                key_member_offset,
                _pad: 0,
                base_or_keys_start: 0,
                types_start: 0,
                count: 0,
                criticalities_start: NO_CRITICALITIES,
            }
        } else {
            let min_key = deduped[0].key;
            let max_key = deduped.last().expect("non-empty").key;
            let span_i128 = (max_key as i128) - (min_key as i128) + 1;

            // Strategy 1: DenseLut — O(1) direct index for dense small-span non-negative keys
            // (e.g., S1AP-ELEMENTARY-PROCEDURES ProcedureCode 0..255 with >= 25% occupancy).
            let use_dense = min_key >= 0
                && max_key <= u32::MAX as i64
                && span_i128 <= 256
                && deduped.len() >= 2
                && (deduped.len() as i128) * 4 >= span_i128;

            // Strategy 2: SimdSoaU16 — contiguous sorted &[u16] keys + parallel &[TypeId]
            // (e.g., S1AP ProtocolIE-ID 0..65535 sets like S1SetupRequestIEs).
            let use_simd_u16 = !use_dense && min_key >= 0 && max_key <= u16::MAX as i64;

            if use_dense {
                stats.dense_lut += 1;
                let span = span_i128 as usize;
                let types_start = ioc_tables.types.len() as u32;
                let crits_start = if has_crits {
                    ioc_tables.criticalities.len() as u32
                } else {
                    NO_CRITICALITIES
                };

                ioc_tables.types.resize(ioc_tables.types.len() + span, TypeId::INVALID);
                ioc_tables
                    .presences
                    .resize(ioc_tables.presences.len() + span, NO_PRESENCE);
                ioc_tables
                    .decl_ranks
                    .resize(ioc_tables.decl_ranks.len() + span, NO_DECL_RANK);
                if has_crits {
                    ioc_tables
                        .criticalities
                        .resize(ioc_tables.criticalities.len() + span, 0);
                }
                if let Some(meta) = debug_meta.as_deref_mut() {
                    meta.ioc_key_names
                        .resize(meta.ioc_key_names.len() + span, StrId::INVALID);
                }

                for row in &deduped {
                    let slot = (row.key - min_key) as usize;
                    ioc_tables.types[types_start as usize + slot] = row.target_type;
                    ioc_tables.presences[types_start as usize + slot] =
                        row.presence.unwrap_or(NO_PRESENCE);
                    ioc_tables.decl_ranks[types_start as usize + slot] = row.decl_rank;
                    if has_crits {
                        ioc_tables.criticalities[crits_start as usize + slot] =
                            row.criticality.unwrap_or(0);
                    }
                    if let Some(meta) = debug_meta.as_deref_mut() {
                        if let Some(ref kname) = row.key_name {
                            let sid = meta.push_str(kname);
                            meta.ioc_key_names[types_start as usize + slot] = sid;
                        }
                    }
                }

                IocSetEntry {
                    kind: IocDispatchKind::DenseLut.as_u8(),
                    extensible: ext_u8,
                    key_member_offset,
                    _pad: 0,
                    base_or_keys_start: min_key as u32,
                    types_start,
                    count: span as u32,
                    criticalities_start: crits_start,
                }
            } else if use_simd_u16 {
                stats.simd_soa_u16 += 1;
                let keys_start = ioc_tables.keys_u16.len() as u32;
                let types_start = ioc_tables.types.len() as u32;
                let crits_start = if has_crits {
                    ioc_tables.criticalities.len() as u32
                } else {
                    NO_CRITICALITIES
                };

                for row in &deduped {
                    ioc_tables.keys_u16.push(row.key as u16);
                    ioc_tables.types.push(row.target_type);
                    ioc_tables.presences.push(row.presence.unwrap_or(NO_PRESENCE));
                    ioc_tables.decl_ranks.push(row.decl_rank);
                    if has_crits {
                        ioc_tables.criticalities.push(row.criticality.unwrap_or(0));
                    }
                    if let Some(meta) = debug_meta.as_deref_mut() {
                        let sid = row
                            .key_name
                            .as_deref()
                            .map_or(StrId::INVALID, |s| meta.push_str(s));
                        meta.ioc_key_names.push(sid);
                    }
                }

                IocSetEntry {
                    kind: IocDispatchKind::SimdSoaU16.as_u8(),
                    extensible: ext_u8,
                    key_member_offset,
                    _pad: 0,
                    base_or_keys_start: keys_start,
                    types_start,
                    count: deduped.len() as u32,
                    criticalities_start: crits_start,
                }
            } else {
                stats.sorted_i64 += 1;
                let keys_start = ioc_tables.keys_i64.len() as u32;
                let types_start = ioc_tables.types.len() as u32;
                let crits_start = if has_crits {
                    ioc_tables.criticalities.len() as u32
                } else {
                    NO_CRITICALITIES
                };

                for row in &deduped {
                    ioc_tables.keys_i64.push(row.key);
                    ioc_tables.types.push(row.target_type);
                    ioc_tables.presences.push(row.presence.unwrap_or(NO_PRESENCE));
                    ioc_tables.decl_ranks.push(row.decl_rank);
                    if has_crits {
                        ioc_tables.criticalities.push(row.criticality.unwrap_or(0));
                    }
                    if let Some(meta) = debug_meta.as_deref_mut() {
                        let sid = row
                            .key_name
                            .as_deref()
                            .map_or(StrId::INVALID, |s| meta.push_str(s));
                        meta.ioc_key_names.push(sid);
                    }
                }

                IocSetEntry {
                    kind: IocDispatchKind::SortedI64.as_u8(),
                    extensible: ext_u8,
                    key_member_offset,
                    _pad: 0,
                    base_or_keys_start: keys_start,
                    types_start,
                    count: deduped.len() as u32,
                    criticalities_start: crits_start,
                }
            }
        };

        ioc_tables.sets.push(entry);
        if let Some(meta) = debug_meta {
            let sid = meta.push_str(debug_name);
            meta.ioc_set_names.push(sid);
        }
        self.emitted_sets.insert(emit_key, set_id);
        Ok(set_id)
    }
}

/// Evaluates an object's criticality field (if the governing class defines one matching `value_field`).
pub fn extract_object_criticality(
    symtab: &SymbolTable<'_>,
    class: &CompiledClass,
    obj: &ResolvedObject,
    value_field: &str,
) -> Option<u8> {
    // Match S1AP-PROTOCOL-IES-PAIR (&FirstValue -> &firstCriticality, &SecondValue -> &secondCriticality)
    // as well as standard S1AP-PROTOCOL-IES / S1AP-PROTOCOL-EXTENSION / S1AP-ELEMENTARY-PROCEDURE (&criticality).
    let crit_field_name = match value_field {
        "&FirstValue" if class.field_by_name.contains_key("&firstCriticality") => "&firstCriticality",
        "&SecondValue" if class.field_by_name.contains_key("&secondCriticality") => {
            "&secondCriticality"
        }
        _ if class.field_by_name.contains_key("&criticality") => "&criticality",
        _ => return None,
    };

    let crit_idx = *class.field_by_name.get(crit_field_name)?;
    let CompiledFieldKind::FixedTypeValue { governor, .. } = &class.fields[crit_idx].kind else {
        return None;
    };
    let setting = obj.fields.get(crit_field_name)?;
    let FieldSetting::Value(val) = &setting.setting else {
        return None;
    };
    let gov_mod = class.mod_idx.unwrap_or(setting.mod_idx);
    eval_criticality_u8(symtab, setting.mod_idx, val, gov_mod, governor, &setting.env)
}

/// Evaluates a 3GPP Information Object's `&presence` field (`mandatory=0`, `optional=1`, `conditional=2`).
pub fn extract_object_presence(class: &CompiledClass, obj: &ResolvedObject) -> Option<u8> {
    if !class.field_by_name.contains_key("&presence") {
        return None;
    }
    let setting = obj.fields.get("&presence")?;
    let FieldSetting::Value(val) = &setting.setting else {
        return None;
    };
    match &val.kind {
        ValueKind::Defined { target, .. } => match target.name.as_str() {
            "mandatory" => Some(PRESENCE_MANDATORY),
            "optional" => Some(PRESENCE_OPTIONAL),
            "conditional" => Some(PRESENCE_CONDITIONAL),
            _ => None,
        },
        _ => None,
    }
}

/// Extracts the ASN.1 value identifier name used as an object's key (e.g. `"id-MME-UE-S1AP-ID"`).
pub fn extract_object_key_name(obj: &ResolvedObject, key_field_name: &str) -> Option<String> {
    let setting = obj.fields.get(key_field_name)?;
    let FieldSetting::Value(val) = &setting.setting else {
        return None;
    };
    match &val.kind {
        ValueKind::Defined { target, .. } => Some(target.name.clone()),
        _ => None,
    }
}

/// Evaluates an object's integer field setting (used for set arithmetic & key extraction).
pub fn eval_obj_int_field(
    symtab: &SymbolTable<'_>,
    obj: &ResolvedObject,
    field_name: &str,
) -> Option<i128> {
    let setting = obj.fields.get(field_name)?;
    let FieldSetting::Value(val) = &setting.setting else {
        return None;
    };
    symtab
        .eval_int_value(setting.mod_idx, val, &setting.env, &[], field_name)
        .ok()
}

// ============================================================================
// WITH SYNTAX -> vasn_peg::SyntaxProgram Compilation & Execution Helpers
// ============================================================================

fn compile_with_syntax_program(
    mod_name: &str,
    class_name: &str,
    defn: &ObjectClassDefn,
    field_by_name: &HashMap<String, usize>,
    syntax_ast: &[SyntaxTokenOrGroup],
) -> Result<SyntaxProgram, SemaError> {
    let nodes = convert_syntax_nodes(mod_name, class_name, field_by_name, syntax_ast)?;
    let program = SyntaxProgram::compile(nodes).map_err(|err| SemaError::InvalidWithSyntax {
        module: mod_name.to_owned(),
        class_name: class_name.to_owned(),
        message: err.to_string(),
    })?;

    // X.681 §10.9: Every PrimitiveFieldName of the CLASS must appear precisely once in WITH SYNTAX.
    if program.field_indices().len() != defn.fields.len() {
        return Err(SemaError::InvalidWithSyntax {
            module: mod_name.to_owned(),
            class_name: class_name.to_owned(),
            message: format!(
                "WITH SYNTAX covers {} of {} CLASS fields (X.681 §10.9)",
                program.field_indices().len(),
                defn.fields.len()
            ),
        });
    }

    Ok(program)
}

fn convert_syntax_nodes(
    mod_name: &str,
    class_name: &str,
    field_by_name: &HashMap<String, usize>,
    items: &[SyntaxTokenOrGroup],
) -> Result<Vec<SyntaxNode>, SemaError> {
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        match item {
            SyntaxTokenOrGroup::Literal(word, _) => out.push(SyntaxNode::Literal(word.clone())),
            SyntaxTokenOrGroup::Field(name, _) => {
                let Some(&idx) = field_by_name.get(name.as_str()) else {
                    return Err(SemaError::InvalidWithSyntax {
                        module: mod_name.to_owned(),
                        class_name: class_name.to_owned(),
                        message: format!("WITH SYNTAX references unknown CLASS field '{name}'"),
                    });
                };
                out.push(SyntaxNode::Field {
                    field_name: name.clone(),
                    field_idx: idx as u16,
                });
            }
            SyntaxTokenOrGroup::OptionalGroup(inner, _) => {
                let converted = convert_syntax_nodes(mod_name, class_name, field_by_name, inner)?;
                out.push(SyntaxNode::Optional(converted));
            }
        }
    }
    Ok(out)
}

#[inline]
fn match_syntax_literal(tok: &Token, expected: &str) -> bool {
    if expected == "," {
        tok.kind == TokenKind::Comma
    } else {
        tok.as_word_str() == Some(expected)
    }
}

fn parse_field_setting(
    c: &mut parser::Cursor<'_>,
    field: &CompiledClassField,
) -> PegResult<FieldSetting> {
    match &field.kind {
        CompiledFieldKind::TypeField { .. } => {
            let ty = parser::types::parse_type(c)?;
            Ok(FieldSetting::Type(ty))
        }
        CompiledFieldKind::FixedTypeValue { .. } | CompiledFieldKind::VariableTypeValue { .. } => {
            let val = parser::values::parse_value(c)?;
            Ok(FieldSetting::Value(val))
        }
        CompiledFieldKind::FixedTypeValueSet { .. }
        | CompiledFieldKind::VariableTypeValueSet { .. }
        | CompiledFieldKind::ObjectSetLink { .. } => {
            let raw = parser::capture_balanced_braces(c)?;
            Ok(FieldSetting::Raw(raw))
        }
        CompiledFieldKind::ObjectLink { .. } => {
            if matches!(
                c.peek(),
                Some(Token {
                    kind: TokenKind::LBrace,
                    ..
                })
            ) {
                let raw = parser::capture_balanced_braces(c)?;
                Ok(FieldSetting::Raw(raw))
            } else {
                let val = parser::values::parse_value(c)?;
                Ok(FieldSetting::Value(val))
            }
        }
    }
}

/// Parses an X.681 §11.5 `DefaultSyntax ::= "{" FieldSetting ","* "}"` object body.
fn parse_default_syntax_object(
    c: &mut parser::Cursor<'_>,
    class: &CompiledClass,
) -> Result<Vec<(u16, FieldSetting)>, String> {
    let mut out = Vec::new();
    while !c.is_eof() {
        let Some(tok) = c.peek() else {
            break;
        };
        let fname = match &tok.kind {
            TokenKind::AmpUpperIdent(s) | TokenKind::AmpLowerIdent(s) => s.clone(),
            other => {
                return Err(format!(
                    "expected `&field` in DefaultSyntax object, found {other:?}"
                ));
            }
        };
        c.advance();
        let Some(&idx) = class.field_by_name.get(&fname) else {
            return Err(format!(
                "unknown field '{fname}' in DefaultSyntax object for CLASS '{}'",
                class.name
            ));
        };
        let setting = parse_field_setting(c, &class.fields[idx])
            .map_err(|e| format!("failed to parse DefaultSyntax setting for '{fname}': {e}"))?;
        out.push((idx as u16, setting));
        if matches!(
            c.peek(),
            Some(Token {
                kind: TokenKind::Comma,
                ..
            })
        ) {
            c.advance();
        } else {
            break;
        }
    }
    if !c.is_eof() {
        return Err("unexpected trailing tokens in DefaultSyntax object".to_owned());
    }
    Ok(out)
}

/// Builds the built-in X.681 Annex A (`TYPE-IDENTIFIER`) and Annex B (`ABSTRACT-SYNTAX`) classes.
fn build_builtin_class(bc: BuiltinClass) -> Result<CompiledClass, SemaError> {
    let oid_type = Type {
        kind: TypeKind::ObjectIdentifier,
        constraints: Vec::new(),
        span: ByteSpan::empty(0),
    };

    match bc {
        BuiltinClass::TypeIdentifier => {
            let fields = vec![
                CompiledClassField {
                    name: "&id".to_owned(),
                    is_upper: false,
                    optional: false,
                    kind: CompiledFieldKind::FixedTypeValue {
                        governor: oid_type,
                        unique: true,
                        default: None,
                    },
                },
                CompiledClassField {
                    name: "&Type".to_owned(),
                    is_upper: true,
                    optional: false,
                    kind: CompiledFieldKind::TypeField { default: None },
                },
            ];
            let mut field_by_name = HashMap::new();
            field_by_name.insert("&id".to_owned(), 0);
            field_by_name.insert("&Type".to_owned(), 1);
            let prog = SyntaxProgram::compile(vec![
                SyntaxNode::Field {
                    field_name: "&Type".to_owned(),
                    field_idx: 1,
                },
                SyntaxNode::Literal("IDENTIFIED".to_owned()),
                SyntaxNode::Literal("BY".to_owned()),
                SyntaxNode::Field {
                    field_name: "&id".to_owned(),
                    field_idx: 0,
                },
            ])
            .map_err(|e| SemaError::InvalidWithSyntax {
                module: "<builtin>".to_owned(),
                class_name: "TYPE-IDENTIFIER".to_owned(),
                message: e.to_string(),
            })?;
            Ok(CompiledClass {
                key: ClassKey::Builtin(bc),
                name: "TYPE-IDENTIFIER".to_owned(),
                mod_idx: None,
                fields,
                field_by_name,
                unique_field: Some(0),
                syntax_program: Some(prog),
            })
        }
        BuiltinClass::AbstractSyntax => {
            let prop_type = Type {
                kind: TypeKind::BitString {
                    named_bits: Vec::new(),
                },
                constraints: Vec::new(),
                span: ByteSpan::empty(0),
            };
            let fields = vec![
                CompiledClassField {
                    name: "&id".to_owned(),
                    is_upper: false,
                    optional: false,
                    kind: CompiledFieldKind::FixedTypeValue {
                        governor: oid_type,
                        unique: true,
                        default: None,
                    },
                },
                CompiledClassField {
                    name: "&Type".to_owned(),
                    is_upper: true,
                    optional: false,
                    kind: CompiledFieldKind::TypeField { default: None },
                },
                CompiledClassField {
                    name: "&property".to_owned(),
                    is_upper: false,
                    optional: false,
                    kind: CompiledFieldKind::FixedTypeValue {
                        governor: prop_type,
                        unique: false,
                        default: Some(Value {
                            kind: ValueKind::Braced(crate::ast::BracedValue::Empty),
                            span: ByteSpan::empty(0),
                        }),
                    },
                },
            ];
            let mut field_by_name = HashMap::new();
            field_by_name.insert("&id".to_owned(), 0);
            field_by_name.insert("&Type".to_owned(), 1);
            field_by_name.insert("&property".to_owned(), 2);
            let prog = SyntaxProgram::compile(vec![
                SyntaxNode::Field {
                    field_name: "&Type".to_owned(),
                    field_idx: 1,
                },
                SyntaxNode::Literal("IDENTIFIED".to_owned()),
                SyntaxNode::Literal("BY".to_owned()),
                SyntaxNode::Field {
                    field_name: "&id".to_owned(),
                    field_idx: 0,
                },
                SyntaxNode::Optional(vec![
                    SyntaxNode::Literal("HAS".to_owned()),
                    SyntaxNode::Literal("PROPERTY".to_owned()),
                    SyntaxNode::Field {
                        field_name: "&property".to_owned(),
                        field_idx: 2,
                    },
                ]),
            ])
            .map_err(|e| SemaError::InvalidWithSyntax {
                module: "<builtin>".to_owned(),
                class_name: "ABSTRACT-SYNTAX".to_owned(),
                message: e.to_string(),
            })?;
            Ok(CompiledClass {
                key: ClassKey::Builtin(bc),
                name: "ABSTRACT-SYNTAX".to_owned(),
                mod_idx: None,
                fields,
                field_by_name,
                unique_field: Some(0),
                syntax_program: Some(prog),
            })
        }
    }
}
