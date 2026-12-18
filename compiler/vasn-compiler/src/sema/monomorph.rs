//! ITU-T X.683 parameterization, hygienic parameter binding (§9.8), monomorphization cache,
//! and circular/infinite-expansion cycle detection (§8.6–§8.8).

use std::collections::{BTreeMap, HashMap};

use vasn_ir::TypeId;

use crate::ast::{
    ActualParameter, ActualParameterList, Assignment, ParameterList, Type, TypeKind, Value,
    ValueKind,
};
use crate::sema::error::SemaError;
use crate::sema::ioc_eval::{ClassKey, IocRegistry, ResolvedObject, ResolvedObjectSet};
use crate::sema::resolver::{ModIdx, ResolvedSymbol, SymbolLoc, SymbolTable};

/// Maximum nested parameterized template instantiation depth before rejecting as non-terminating.
const MAX_MONO_DEPTH: usize = 64;

/// Bound parameter environment mapping `DummyReference` names to caller-resolved values/types/sets.
pub type ParamEnv = BTreeMap<String, ResolvedParam>;

/// A resolved X.683 actual parameter bound hygienically in the caller's scope (X.683 §9.8).
#[derive(Debug, Clone)]
pub enum ResolvedParam {
    /// Type actual parameter (`Type` + its defining caller module and caller env).
    Type {
        /// Caller's module index for hygienic name resolution.
        mod_idx: ModIdx,
        /// Actual type AST.
        ty: Type,
        /// Caller's parameter environment.
        env: ParamEnv,
        /// Canonical cache key for this actual type.
        key: String,
    },
    /// Evaluated integer constant actual parameter (e.g. `lowerBound`, `upperBound`).
    Int(i128),
    /// General non-integer value actual parameter.
    Value {
        /// Caller's module index.
        mod_idx: ModIdx,
        /// Actual value AST.
        val: Value,
        /// Caller's parameter environment.
        env: ParamEnv,
        /// Canonical key.
        key: String,
    },
    /// Resolved X.681 Information Object Set actual parameter (e.g. `{S1SetupRequestIEs}`).
    ObjectSet(ResolvedObjectSet),
    /// Resolved X.681 Information Object actual parameter.
    Object(ResolvedObject),
    /// Resolved X.681 Information Object Class actual parameter.
    Class(ClassKey),
}

impl ResolvedParam {
    /// Returns a deterministic canonical cache key fragment for monomorphization deduplication.
    pub fn cache_key(&self) -> ParamKey {
        match self {
            Self::Type { key, .. } => ParamKey::Type(key.clone()),
            Self::Int(v) => ParamKey::Int(*v),
            Self::Value { key, .. } => ParamKey::Value(key.clone()),
            Self::ObjectSet(os) => ParamKey::ObjectSet(os.canonical_key.clone()),
            Self::Object(obj) => ParamKey::Object(format!("{:?}:{:?}", obj.class_key, obj.mod_idx)),
            Self::Class(ck) => ParamKey::Class(*ck),
        }
    }

    /// Returns a full canonical cache key string preserving constraints (never lossy like
    /// [`Self::display_label`]).
    pub fn canonical_key_str(&self) -> String {
        match self {
            Self::Type { key, .. } => key.clone(),
            Self::Int(v) => format!("INT:{v}"),
            Self::Value { key, .. } => format!("VAL:{key}"),
            Self::ObjectSet(os) => format!("OS:{}", os.canonical_key),
            Self::Object(obj) => format!("OBJ:{:?}:{:?}", obj.class_key, obj.mod_idx),
            Self::Class(ck) => format!("CLASS:{ck:?}"),
        }
    }

    /// Returns a concise human-readable label for debug type naming (e.g. `S1SetupRequestIEs`).
    pub fn display_label(&self) -> String {
        match self {
            Self::Type { ty, .. } => short_type_label(ty),
            Self::Int(v) => v.to_string(),
            Self::Value { key, .. } => key.clone(),
            Self::ObjectSet(os) => os.canonical_name.clone(),
            Self::Object(_) => "obj".to_owned(),
            Self::Class(ck) => format!("{ck:?}"),
        }
    }
}

fn short_type_label(ty: &Type) -> String {
    match &ty.kind {
        TypeKind::Boolean => "BOOLEAN".to_owned(),
        TypeKind::Integer { .. } => "INTEGER".to_owned(),
        TypeKind::BitString { .. } => "BIT-STRING".to_owned(),
        TypeKind::OctetString => "OCTET-STRING".to_owned(),
        TypeKind::Null => "NULL".to_owned(),
        TypeKind::Enumerated(_) => "ENUMERATED".to_owned(),
        TypeKind::Sequence(_) => "SEQUENCE".to_owned(),
        TypeKind::SequenceOf(_) => "SEQUENCE-OF".to_owned(),
        TypeKind::Choice(_) => "CHOICE".to_owned(),
        TypeKind::Defined { target, .. } => target.name.clone(),
        TypeKind::Tagged { inner, .. } => format!("[tag]{}", short_type_label(inner)),
        other => format!("{other:?}"),
    }
}

/// Deterministic canonical cache key for a single resolved actual parameter.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ParamKey {
    /// Canonical type expression key.
    Type(String),
    /// Integer value key.
    Int(i128),
    /// Non-integer value key.
    Value(String),
    /// Canonical object set key.
    ObjectSet(String),
    /// Object key.
    Object(String),
    /// Class key.
    Class(ClassKey),
}

/// Canonical deduplication key for a monomorphized parameterized type instantiation.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct MonoKey {
    /// Defining location of the parameterized template assignment.
    pub loc: SymbolLoc,
    /// Canonical keys of the actual parameters in positional order.
    pub args: Vec<ParamKey>,
    /// Optional explicit per-path `StaticCap` override so distinct caps don't alias.
    pub cap_override: Option<u16>,
    /// Optional canonical key of outer constraints applied at the instantiation site.
    pub outer_constraints_key: Option<String>,
}

/// Active instantiation frame used to detect X.683 §8.7 (infinite expansion) and
/// X.683 §8.8 (unguarded circularity) without stack overflow.
#[derive(Debug, Clone)]
struct ActiveFrame {
    loc: SymbolLoc,
    mono_key: MonoKey,
    display_name: String,
    /// Becomes `true` if a cycle-guarding boundary (`OPTIONAL`, `CHOICE`, `SEQUENCE OF`, `SET OF`)
    /// is entered while lowering the body of this frame.
    guarded_below: bool,
}

/// Outcome of checking whether a parameterized instantiation is already cached, validly recursive,
/// or ready to be freshly lowered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MonoLookup {
    /// Already lowered (or validly guarded-recursive) with a pre-allocated [`TypeId`].
    Existing(TypeId),
    /// Not yet lowered; caller should pre-allocate a [`TypeId`], call [`MonoTracker::begin`],
    /// lower the template body, and call [`MonoTracker::end`].
    NeedsLowering,
}

/// Tracks monomorphization cache and active instantiation stack across lowering.
#[derive(Debug, Default)]
pub struct MonoTracker {
    cache: HashMap<MonoKey, TypeId>,
    active: Vec<ActiveFrame>,
}

impl MonoTracker {
    /// Creates an empty monomorphization tracker.
    pub fn new() -> Self {
        Self::default()
    }

    /// Checks for X.683 §8.7/§8.8 cycles and existing cache entries before instantiating `key`.
    pub fn probe(&self, key: &MonoKey, template_name: &str) -> Result<MonoLookup, SemaError> {
        if self.active.len() >= MAX_MONO_DEPTH {
            let mut chain: Vec<String> = self.active.iter().map(|f| f.display_name.clone()).collect();
            chain.push(template_name.to_owned());
            return Err(SemaError::CircularParameterization {
                template: template_name.to_owned(),
                chain,
            });
        }

        // Check if this exact instantiation or template is currently active on the call stack.
        if let Some(pos) = self.active.iter().position(|f| f.mono_key == *key) {
            // X.683 §8.8 Guarded Cycle Rule: there MUST be at least one guard (OPTIONAL / CHOICE /
            // SEQUENCE OF / SET OF) along the cycle!
            let is_guarded = self.active[pos..].iter().any(|f| f.guarded_below);
            if !is_guarded {
                let mut chain: Vec<String> = self.active[pos..]
                    .iter()
                    .map(|f| f.display_name.clone())
                    .collect();
                chain.push(template_name.to_owned());
                return Err(SemaError::CircularParameterization {
                    template: template_name.to_owned(),
                    chain,
                });
            }
            if let Some(&tid) = self.cache.get(key) {
                return Ok(MonoLookup::Existing(tid));
            }
        }

        // X.683 §8.7 Finiteness Rule: same template re-entered on the active stack with
        // DIFFERENT (e.g. growing `[0] T`) actual parameters -> infinite monomorphization!
        if let Some(pos) = self.active.iter().position(|f| f.loc == key.loc) {
            let mut chain: Vec<String> = self.active[pos..]
                .iter()
                .map(|f| f.display_name.clone())
                .collect();
            chain.push(template_name.to_owned());
            return Err(SemaError::CircularParameterization {
                template: template_name.to_owned(),
                chain,
            });
        }

        if let Some(&tid) = self.cache.get(key) {
            return Ok(MonoLookup::Existing(tid));
        }

        Ok(MonoLookup::NeedsLowering)
    }

    /// Registers a pre-allocated [`TypeId`] for `key` and pushes an active instantiation frame.
    pub fn begin(&mut self, key: MonoKey, display_name: String, tid: TypeId) {
        self.cache.insert(key.clone(), tid);
        self.active.push(ActiveFrame {
            loc: key.loc,
            mono_key: key,
            display_name,
            guarded_below: false,
        });
    }

    /// Pops the top active instantiation frame after lowering finishes.
    pub fn end(&mut self) {
        self.active.pop();
    }

    /// Marks the innermost active instantiation frame as having crossed a cycle-guarding construct
    /// (`OPTIONAL`, `CHOICE`, `SEQUENCE OF`, or `SET OF`), returning the previous guard flag so
    /// the caller can restore it on exit.
    pub fn push_guard(&mut self) -> Option<bool> {
        let frame = self.active.last_mut()?;
        let prev = frame.guarded_below;
        frame.guarded_below = true;
        Some(prev)
    }

    /// Restores the guard flag saved by [`Self::push_guard`].
    pub fn pop_guard(&mut self, saved: Option<bool>) {
        if let (Some(prev), Some(frame)) = (saved, self.active.last_mut()) {
            frame.guarded_below = prev;
        }
    }
}

/// Deterministic canonical string representation of a non-empty `ParamEnv`.
fn canonical_env_suffix(env: &ParamEnv) -> String {
    if env.is_empty() {
        String::new()
    } else {
        let entries: Vec<String> = env
            .iter()
            .map(|(k, v)| format!("{k}={}", v.canonical_key_str()))
            .collect();
        format!("[env:{}]", entries.join(","))
    }
}

/// Computes a deterministic canonical string key for a type AST in `(mod_idx, env)`.
///
/// Whenever `env` is non-empty, any type carrying constraints, braced actuals, or
/// composite sub-types incorporates the canonical `env` bindings so distinct
/// outer instantiations sharing the same AST nodes never collide in the cache.
pub fn canonical_type_key(
    symtab: &SymbolTable<'_>,
    mod_idx: ModIdx,
    ty: &Type,
    env: &ParamEnv,
) -> String {
    let env_tag = canonical_env_suffix(env);
    let constraints_key = if ty.constraints.is_empty() {
        String::new()
    } else {
        format!("({:?}){env_tag}", ty.constraints)
    };
    match &ty.kind {
        TypeKind::Boolean => format!("BOOLEAN{constraints_key}"),
        TypeKind::Null => format!("NULL{constraints_key}"),
        TypeKind::Real => format!("REAL{constraints_key}"),
        TypeKind::ObjectIdentifier => format!("OID{constraints_key}"),
        TypeKind::RelativeOid => format!("REL-OID{constraints_key}"),
        TypeKind::OctetString => format!("OCTET-STRING{constraints_key}"),
        TypeKind::BitString { .. } => format!("BIT-STRING{constraints_key}"),
        TypeKind::Integer { .. } => format!("INTEGER{constraints_key}"),
        TypeKind::RestrictedString(k) => format!("{k:?}{constraints_key}"),
        TypeKind::SequenceOf(so) => {
            let elem_key = canonical_type_key(symtab, mod_idx, &so.element, env);
            let size_key = match &so.constraint {
                Some(sc) => format!("SIZE({sc:?}){env_tag}"),
                None => String::new(),
            };
            format!("SEQ-OF[{size_key}]({elem_key}){constraints_key}")
        }
        TypeKind::SetOf(so) => {
            let elem_key = canonical_type_key(symtab, mod_idx, &so.element, env);
            let size_key = match &so.constraint {
                Some(sc) => format!("SIZE({sc:?}){env_tag}"),
                None => String::new(),
            };
            format!("SET-OF[{size_key}]({elem_key}){constraints_key}")
        }
        TypeKind::Tagged { tag, inner, .. } => {
            let inner_key = canonical_type_key(symtab, mod_idx, inner, env);
            format!(
                "[{:?}:{:?}]{inner_key}{constraints_key}",
                tag.class, tag.number
            )
        }
        TypeKind::Defined { target, params } => {
            if target.module.is_none() && params.is_none() {
                if let Some(bound) = env.get(&target.name) {
                    let inner_key = bound.canonical_key_str();
                    return format!("{inner_key}{constraints_key}");
                }
            }
            let base = if let Some(m) = &target.module {
                format!("{m}.{}", target.name)
            } else {
                format!("{}.{}", symtab.module(mod_idx).name, target.name)
            };
            let with_params = if let Some(p) = params {
                let arg_keys: Vec<String> = p
                    .params
                    .iter()
                    .map(|ap| match ap {
                        ActualParameter::Type(t) => canonical_type_key(symtab, mod_idx, t, env),
                        ActualParameter::Value(v) => {
                            if let Ok(n) = symtab.eval_int_value(mod_idx, v, env, &[], "param") {
                                format!("INT:{n}")
                            } else {
                                format!("VAL:{v:?}{env_tag}")
                            }
                        }
                        ActualParameter::Braced { raw, .. } => {
                            format!("BRACED:{:?}{env_tag}", raw.tokens)
                        }
                    })
                    .collect();
                format!("{base}<{}>", arg_keys.join(","))
            } else {
                base
            };
            format!("{with_params}{constraints_key}")
        }
        other => format!(
            "{}@{mod_idx}:{other:?}{constraints_key}{env_tag}",
            symtab.module(mod_idx).name
        ),
    }
}

/// Evaluates `actuals` in `(caller_mod, caller_env)` and binds them positionally against
/// `formal_params` (X.683 §9.6 & §9.8 hygiene), returning `(callee_env, param_keys, display_args)`.
#[allow(clippy::too_many_arguments)]
pub fn bind_actual_parameters(
    symtab: &SymbolTable<'_>,
    ioc_reg: &mut IocRegistry,
    template_mod: ModIdx,
    template_name: &str,
    formal_params: &ParameterList,
    caller_mod: ModIdx,
    caller_env: &ParamEnv,
    actuals: &ActualParameterList,
) -> Result<(ParamEnv, Vec<ParamKey>, Vec<String>), SemaError> {
    if formal_params.params.len() != actuals.params.len() {
        return Err(SemaError::ArityMismatch {
            template: template_name.to_owned(),
            expected: formal_params.params.len(),
            actual: actuals.params.len(),
        });
    }

    let mut callee_env = ParamEnv::new();
    let mut keys = Vec::with_capacity(actuals.params.len());
    let mut labels = Vec::with_capacity(actuals.params.len());

    for (formal, actual) in formal_params.params.iter().zip(actuals.params.iter()) {
        let resolved = resolve_single_actual(
            symtab,
            ioc_reg,
            template_mod,
            template_name,
            formal,
            &callee_env,
            caller_mod,
            caller_env,
            actual,
        )?;
        keys.push(resolved.cache_key());
        labels.push(resolved.display_label());
        callee_env.insert(formal.dummy_ref.clone(), resolved);
    }

    Ok((callee_env, keys, labels))
}

#[allow(clippy::too_many_arguments)]
fn resolve_single_actual(
    symtab: &SymbolTable<'_>,
    ioc_reg: &mut IocRegistry,
    template_mod: ModIdx,
    template_name: &str,
    formal: &crate::ast::Parameter,
    callee_env: &ParamEnv,
    caller_mod: ModIdx,
    caller_env: &ParamEnv,
    actual: &ActualParameter,
) -> Result<ResolvedParam, SemaError> {
    // Determine whether the formal parameter is governed by an ObjectClass (i.e. Object or ObjectSet).
    let governed_class = resolve_formal_class_governor(
        symtab,
        ioc_reg,
        template_mod,
        formal.governor.as_ref(),
        callee_env,
    )?;

    if let Some(class_key) = governed_class {
        let dummy_is_upper = formal
            .dummy_ref
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_uppercase());
        if dummy_is_upper {
            // Governed by a CLASS + Uppercase dummy -> Information Object Set (X.683 §8.3).
            match actual {
                ActualParameter::Braced {
                    object_set: Some(spec),
                    ..
                } => {
                    let resolved_os = ioc_reg.eval_object_set_spec(
                        symtab,
                        caller_mod,
                        caller_env,
                        class_key,
                        spec,
                        template_name,
                    )?;
                    return Ok(ResolvedParam::ObjectSet(resolved_os));
                }
                ActualParameter::Braced {
                    object_set: None,
                    raw,
                } => {
                    // Fallback: parse raw tokens as ObjectSetSpec
                    let resolved_os = ioc_reg.eval_object_set_raw(
                        symtab,
                        caller_mod,
                        caller_env,
                        class_key,
                        raw,
                        template_name,
                    )?;
                    return Ok(ResolvedParam::ObjectSet(resolved_os));
                }
                ActualParameter::Type(ty) => {
                    // Some specs/shorthands pass a bare ObjectSet name without extra `{}`:
                    if let TypeKind::Defined {
                        target,
                        params: None,
                    } = &ty.kind
                    {
                        if target.module.is_none() {
                            if let Some(ResolvedParam::ObjectSet(os)) = caller_env.get(&target.name)
                            {
                                return Ok(ResolvedParam::ObjectSet(os.clone()));
                            }
                        }
                        let resolved_os = ioc_reg.eval_named_object_set(
                            symtab,
                            caller_mod,
                            class_key,
                            target,
                            template_name,
                        )?;
                        return Ok(ResolvedParam::ObjectSet(resolved_os));
                    }
                    return Err(SemaError::InvalidConstraint {
                        module: symtab.module(caller_mod).name.clone(),
                        context: template_name.to_owned(),
                        message: format!(
                            "expected ObjectSet actual parameter for '{}', found {ty:?}",
                            formal.dummy_ref
                        ),
                    });
                }
                ActualParameter::Value(v) => {
                    return Err(SemaError::InvalidConstraint {
                        module: symtab.module(caller_mod).name.clone(),
                        context: template_name.to_owned(),
                        message: format!(
                            "expected ObjectSet actual parameter for '{}', found value {v:?}",
                            formal.dummy_ref
                        ),
                    });
                }
            }
        } else {
            // Governed by a CLASS + lowercase dummy -> Information Object.
            match actual {
                ActualParameter::Braced { raw, .. } => {
                    let obj = ioc_reg.parse_inline_object(
                        symtab,
                        caller_mod,
                        caller_env,
                        class_key,
                        raw,
                        template_name,
                    )?;
                    return Ok(ResolvedParam::Object(obj));
                }
                ActualParameter::Value(Value {
                    kind:
                        ValueKind::Defined {
                            target,
                            params: None,
                            field_path,
                        },
                    ..
                }) if field_path.is_empty() => {
                    if target.module.is_none() {
                        if let Some(ResolvedParam::Object(obj)) = caller_env.get(&target.name) {
                            return Ok(ResolvedParam::Object(obj.clone()));
                        }
                    }
                    let obj = ioc_reg.eval_named_object(
                        symtab,
                        caller_mod,
                        class_key,
                        target,
                        template_name,
                    )?;
                    return Ok(ResolvedParam::Object(obj));
                }
                other => {
                    return Err(SemaError::InvalidConstraint {
                        module: symtab.module(caller_mod).name.clone(),
                        context: template_name.to_owned(),
                        message: format!(
                            "expected Information Object actual parameter for '{}', found {other:?}",
                            formal.dummy_ref
                        ),
                    });
                }
            }
        }
    }

    // Not governed by a CLASS -> Type, Value, ValueSet, or ungoverned Class.
    match actual {
        ActualParameter::Type(ty) => {
            // Check if this is actually a DefinedObjectClass reference when formal has no governor.
            if formal.governor.is_none() {
                if let TypeKind::Defined {
                    target,
                    params: None,
                } = &ty.kind
                {
                    if target.module.is_none() {
                        if let Some(bound) = caller_env.get(&target.name) {
                            return Ok(bound.clone());
                        }
                    }
                    if let Ok(sym) = symtab.resolve(caller_mod, target, template_name) {
                        match sym {
                            ResolvedSymbol::BuiltinClass(bc) => {
                                return Ok(ResolvedParam::Class(ClassKey::Builtin(bc)));
                            }
                            ResolvedSymbol::Assignment(loc)
                                if matches!(symtab.assignment(loc), Assignment::ObjectClass(_)) =>
                            {
                                let ck = ioc_reg.resolve_class_key(symtab, loc)?;
                                return Ok(ResolvedParam::Class(ck));
                            }
                            _ => {}
                        }
                    }
                }
            }
            let key = canonical_type_key(symtab, caller_mod, ty, caller_env);
            Ok(ResolvedParam::Type {
                mod_idx: caller_mod,
                ty: ty.clone(),
                env: caller_env.clone(),
                key,
            })
        }
        ActualParameter::Value(val) => {
            if let Ok(n) = symtab.eval_int_value(caller_mod, val, caller_env, &[], template_name) {
                Ok(ResolvedParam::Int(n))
            } else {
                let key = format!("{val:?}");
                Ok(ResolvedParam::Value {
                    mod_idx: caller_mod,
                    val: val.clone(),
                    env: caller_env.clone(),
                    key,
                })
            }
        }
        ActualParameter::Braced { raw, .. } => {
            // ValueSet or braced value passed to a non-class-governed parameter.
            let key = format!("braced:{:?}", raw.span);
            Ok(ResolvedParam::Value {
                mod_idx: caller_mod,
                val: Value {
                    kind: ValueKind::Braced(crate::ast::BracedValue::Raw(raw.clone())),
                    span: raw.span,
                },
                env: caller_env.clone(),
                key,
            })
        }
    }
}

/// Checks if a formal parameter's governor resolves to an Information Object Class.
fn resolve_formal_class_governor(
    symtab: &SymbolTable<'_>,
    ioc_reg: &mut IocRegistry,
    template_mod: ModIdx,
    governor: Option<&Type>,
    callee_env: &ParamEnv,
) -> Result<Option<ClassKey>, SemaError> {
    let Some(gov) = governor else {
        return Ok(None);
    };
    let TypeKind::Defined {
        target,
        params: None,
    } = &gov.kind
    else {
        return Ok(None);
    };
    if target.module.is_none() {
        if let Some(ResolvedParam::Class(ck)) = callee_env.get(&target.name) {
            return Ok(Some(*ck));
        }
    }
    let Ok(sym) = symtab.resolve(template_mod, target, &target.name) else {
        return Ok(None);
    };
    match sym {
        ResolvedSymbol::BuiltinClass(bc) => Ok(Some(ClassKey::Builtin(bc))),
        ResolvedSymbol::Assignment(loc) => match symtab.assignment(loc) {
            Assignment::ObjectClass(_) => Ok(Some(ioc_reg.resolve_class_key(symtab, loc)?)),
            _ => Ok(None),
        },
    }
}
