//! Dual APER & UPER precomputed `vasn-ir` table lowering pass (`X.691` ALIGNED & UNALIGNED).

use std::collections::{HashMap, HashSet};

use vasn_ir::{
    AlphabetCompactFlags, AlphabetEntry, AperRegime, AperTypeDesc, EnumValueEntry, ExtGroupEntry,
    ExtGroupFlags, IrValidator, MemberEntry, MemberFlags, NO_DEFAULT_OR_IOC, NO_EXT_GROUP,
    NO_PAYLOAD, OwnedDebugMeta, OwnedIrTables, PREAMBLE_BITS_OVERFLOW, SimdOpHint, StorageRepr,
    StrId, TypeFlags, TypeId, TypeKind as IrTypeKind, UperRegime, UperTypeDesc, WideRangeEntry,
};

use crate::ast::{
    AlternativeTypeLists, Assignment, ComponentModifier, ComponentTypeLists, Constraint,
    ConstraintSpec, ExtensionAddition, ExtensionAdditionAlternative, NamedNumber,
    RestrictedStringKind, SequenceOfType, SetAssignmentBody, TagDefault, TagMode, Type, TypeKind,
};
use crate::sema::constraints::{
    EnclosingField, EnclosingFrame, compute_canonical_tag, compute_effective_alphabet,
    compute_effective_int_constraint, compute_effective_size_constraint, find_component_relation,
    find_containing_type, has_explicit_tag, resolve_at_notation,
};
use crate::sema::error::SemaError;
use crate::sema::ioc_eval::{
    ClassKey, CompiledFieldKind, EmittedIocKey, FieldSetting, IocDispatchRow, IocRegistry,
    eval_obj_int_field, extract_object_criticality, extract_object_key_name,
    extract_object_presence,
};
use crate::sema::monomorph::{
    MonoKey, MonoLookup, MonoTracker, ParamEnv, ResolvedParam, bind_actual_parameters,
};
use crate::sema::resolver::{
    ModIdx, ResolvedSymbol, SymbolLoc, SymbolTable, expand_component_list, resolve_enumerated,
};
use crate::sema::{CompileStats, CompiledSchema, CompilerConfig, StoragePolicy};

/// Lowers a validated multi-module [`SymbolTable`] into a verified [`CompiledSchema`].
pub fn lower_to_ir(
    symtab: &SymbolTable<'_>,
    config: &CompilerConfig,
) -> Result<CompiledSchema, SemaError> {
    let mut ctx = LowerCtx::new(symtab, config);
    ctx.run()?;
    ctx.finish()
}

struct LowerCtx<'a> {
    symtab: &'a SymbolTable<'a>,
    config: &'a CompilerConfig,
    tables: OwnedIrTables,
    stats: CompileStats,
    ioc_reg: IocRegistry,
    mono: MonoTracker,
    /// Pre-allocated `TypeId` for every non-parameterized top-level `TypeAssignment` and `ValueSet`.
    named_types: HashMap<SymbolLoc, TypeId>,
    /// Deduplication map for strings interned into `OwnedDebugMeta`.
    str_intern: HashMap<String, StrId>,
    /// Active lexical enclosing container stack for X.682 §10.10 `@` / `@.` resolution.
    enclosing_stack: Vec<EnclosingFrame>,
    /// Active type/member path segments for `CompilerConfig::path_caps` and `DebugMeta` naming.
    path_stack: Vec<String>,
    /// Current sibling member index when lowering a field of a `SEQUENCE`/`SET` (for `key_member_offset`).
    current_member_idx: Option<usize>,
    /// Sibling indices inside the innermost struct that were referenced via `@key` (to set `MemberFlags::UNIQUE`).
    referenced_key_members: Vec<HashSet<usize>>,
}

impl<'a> LowerCtx<'a> {
    fn new(symtab: &'a SymbolTable<'a>, config: &'a CompilerConfig) -> Self {
        let mut tables = OwnedIrTables::new();
        if config.emit_debug_meta {
            tables.debug = Some(OwnedDebugMeta::default());
        }
        let stats = CompileStats {
            module_count: symtab.modules.len(),
            ..CompileStats::default()
        };

        Self {
            symtab,
            config,
            tables,
            stats,
            ioc_reg: IocRegistry::new(),
            mono: MonoTracker::new(),
            named_types: HashMap::new(),
            str_intern: HashMap::new(),
            enclosing_stack: Vec::new(),
            path_stack: Vec::new(),
            current_member_idx: None,
            referenced_key_members: Vec::new(),
        }
    }

    fn run(&mut self) -> Result<(), SemaError> {
        // Phase A: Compile all top-level CLASS definitions eagerly to catch any invalid WITH SYNTAX.
        for (mod_idx, module) in self.symtab.modules.iter().enumerate() {
            for (assign_idx, assign) in module.assignments.iter().enumerate() {
                if let Assignment::ObjectClass(oc) = assign {
                    if oc.params.is_none() {
                        let loc = SymbolLoc {
                            mod_idx,
                            assign_idx,
                        };
                        let key = self.ioc_reg.resolve_class_key(self.symtab, loc)?;
                        let _ = self.ioc_reg.get_or_compile_class(self.symtab, key)?;
                    }
                }
            }
        }

        // Phase B: Pre-allocate TypeId slots for all non-parameterized top-level TypeAssignments
        // (enables clean recursive types in LTE/NR RRC without forward-reference issues!).
        let mut top_level_types: Vec<(SymbolLoc, TypeId, String)> = Vec::new();
        for (mod_idx, module) in self.symtab.modules.iter().enumerate() {
            for (assign_idx, assign) in module.assignments.iter().enumerate() {
                let loc = SymbolLoc {
                    mod_idx,
                    assign_idx,
                };
                match assign {
                    Assignment::Type(ta) if ta.params.is_none() => {
                        // Skip simple CLASS alias `C2 ::= C1` (not a runtime type).
                        if self.is_class_alias(loc) {
                            continue;
                        }
                        let tid = self.alloc_type_slot(&ta.name, &module.name);
                        self.named_types.insert(loc, tid);
                        if self.symtab.is_exported(mod_idx, &ta.name) {
                            self.tables.root_types.push(tid);
                        }
                        top_level_types.push((loc, tid, ta.name.clone()));
                    }
                    _ => {}
                }
            }
        }

        // Phase C: Lower every pre-allocated top-level type body.
        let empty_env = ParamEnv::new();
        for (loc, tid, name) in top_level_types {
            let Assignment::Type(ta) = self.symtab.assignment(loc) else {
                continue;
            };
            self.enclosing_stack.clear();
            self.path_stack.clear();
            self.path_stack.push(name.clone());
            self.lower_type_into_slot(tid, loc.mod_idx, &ta.ty, &empty_env, &[], &name)?;
            self.path_stack.pop();
        }

        // Phase D: Post-lowering refinement pass (once all forward-referenced types are finalized):
        // - Propagate storage_repr/static_cap/fixed_bit_width across Alias chains;
        // - Populate BatchConstrainedInt SIMD hints on homogeneous constrained-int SEQUENCE OF;
        // - Populate FixedBitWindow SIMD hints on non-extensible fixed-bit SEQUENCE/SET.
        self.post_pass_refine();

        Ok(())
    }

    fn finish(mut self) -> Result<CompiledSchema, SemaError> {
        // Mandatory structural validation gate before returning!
        IrValidator::validate(&self.tables.as_view())?;

        self.stats.type_count = self.tables.aper_types.len();
        self.stats.member_count = self.tables.members.len();
        self.stats.ext_group_count = self.tables.ext_groups.len();
        self.stats.enum_value_count = self.tables.enum_values.len();
        self.stats.wide_range_count = self.tables.wide_ranges.len();
        self.stats.alphabet_count = self.tables.alphabets.len();
        self.stats.ioc_set_count = self.tables.ioc.sets.len();
        self.stats.root_type_count = self.tables.root_types.len();
        self.stats.warnings = self.symtab.collect_warnings();

        Ok(CompiledSchema {
            tables: self.tables,
            stats: self.stats,
        })
    }

    fn is_class_alias(&self, loc: SymbolLoc) -> bool {
        let Assignment::Type(ta) = self.symtab.assignment(loc) else {
            return false;
        };
        if let TypeKind::Defined {
            target,
            params: None,
        } = &ta.ty.kind
        {
            if let Ok(sym) = self.symtab.resolve(loc.mod_idx, target, &ta.name) {
                return match sym {
                    ResolvedSymbol::BuiltinClass(_) => true,
                    ResolvedSymbol::Assignment(next) => {
                        matches!(self.symtab.assignment(next), Assignment::ObjectClass(_))
                    }
                };
            }
        }
        false
    }

    fn intern_str(&mut self, s: &str) -> StrId {
        if let Some(&id) = self.str_intern.get(s) {
            return id;
        }
        let Some(debug) = self.tables.debug.as_mut() else {
            return StrId::INVALID;
        };
        let id = debug.push_str(s);
        if id.is_valid() {
            self.str_intern.insert(s.to_owned(), id);
        }
        id
    }

    fn alloc_type_slot(&mut self, type_name: &str, module_name: &str) -> TypeId {
        let tid = TypeId::new(self.tables.aper_types.len() as u32);
        self.tables
            .aper_types
            .push(AperTypeDesc::new_primitive(IrTypeKind::Null, AperRegime::None));
        self.tables
            .uper_types
            .push(UperTypeDesc::new_primitive(IrTypeKind::Null, UperRegime::None));
        if self.tables.debug.is_some() {
            let name_id = self.intern_str(type_name);
            let mod_id = self.intern_str(module_name);
            if let Some(debug) = self.tables.debug.as_mut() {
                debug.type_names.push(name_id);
                debug.type_modules.push(mod_id);
            }
        }
        tid
    }

    fn set_slot(&mut self, tid: TypeId, aper: AperTypeDesc, uper: UperTypeDesc) {
        self.tables.aper_types[tid.index()] = aper;
        self.tables.uper_types[tid.index()] = uper;
    }

    /// Resolves any user-configured `StaticCap` for the current `path_stack` (e.g.
    /// `"S1SetupRequest.protocolIEs"` or `"SupportedTAs"`).
    fn current_path_cap(&self) -> Option<u16> {
        if self.config.path_caps.is_empty() {
            return None;
        }
        let full = self.path_stack.join(".");
        if let Some(&cap) = self.config.path_caps.get(&full) {
            return Some(cap);
        }
        if let Some(last) = self.path_stack.last() {
            if let Some(&cap) = self.config.path_caps.get(last) {
                return Some(cap);
            }
        }
        None
    }

    fn current_debug_name(&self, fallback: &str) -> String {
        if self.path_stack.is_empty() {
            fallback.to_owned()
        } else {
            self.path_stack.join(".")
        }
    }

    /// Lowers a type expression, returning a [`TypeId`] (reusing pre-allocated top-level or
    /// monomorphized IDs whenever possible, or allocating a new anonymous slot).
    fn lower_type_expr(
        &mut self,
        mod_idx: ModIdx,
        ty: &Type,
        env: &ParamEnv,
        context: &str,
    ) -> Result<TypeId, SemaError> {
        // Fast path: bare reference to a non-parameterized top-level type with no extra constraints
        // and no path-specific cap override -> reuse its pre-allocated TypeId!
        if ty.constraints.is_empty() && self.current_path_cap().is_none() {
            match &ty.kind {
                TypeKind::Defined {
                    target,
                    params: None,
                } => {
                    if target.module.is_none() {
                        if let Some(ResolvedParam::Type {
                            mod_idx: p_mod,
                            ty: p_ty,
                            env: p_env,
                            ..
                        }) = env.get(&target.name).cloned()
                        {
                            return self.lower_type_expr(p_mod, &p_ty, &p_env, context);
                        }
                    }
                    if let Ok(ResolvedSymbol::Assignment(loc)) =
                        self.symtab.resolve(mod_idx, target, context)
                    {
                        if let Some(&existing) = self.named_types.get(&loc) {
                            return Ok(existing);
                        }
                    }
                }
                TypeKind::Defined {
                    target,
                    params: Some(actuals),
                } => {
                    return self.instantiate_parameterized(
                        mod_idx,
                        target,
                        actuals,
                        env,
                        &[],
                        None,
                        context,
                    );
                }
                TypeKind::Tagged { inner, .. } | TypeKind::EncodingPrefixed { inner, .. } => {
                    return self.lower_type_expr(mod_idx, inner, env, context);
                }
                _ => {}
            }
        } else if let TypeKind::Defined {
            target,
            params: Some(actuals),
        } = &ty.kind
        {
            let extra: Vec<_> = ty.constraints.iter().map(|c| (mod_idx, c.clone(), env.clone())).collect();
            return self.instantiate_parameterized(
                mod_idx,
                target,
                actuals,
                env,
                &extra,
                None,
                context,
            );
        }

        let dbg_name = self.current_debug_name(context);
        let mod_name = self.symtab.module(mod_idx).name.clone();
        let tid = self.alloc_type_slot(&dbg_name, &mod_name);
        self.lower_type_into_slot(tid, mod_idx, ty, env, &[], &dbg_name)?;
        Ok(tid)
    }

    /// Instantiates an X.683 parameterized type assignment into a cached (or fresh) [`TypeId`],
    /// preserving any `outer_constraints` applied at the instantiation site.
    #[allow(clippy::too_many_arguments)]
    fn instantiate_parameterized(
        &mut self,
        caller_mod: ModIdx,
        target: &crate::ast::DefinedRef,
        actuals: &crate::ast::ActualParameterList,
        caller_env: &ParamEnv,
        outer_constraints: &[(ModIdx, Constraint, ParamEnv)],
        target_slot: Option<TypeId>,
        context: &str,
    ) -> Result<TypeId, SemaError> {
        let ResolvedSymbol::Assignment(loc) = self.symtab.resolve(caller_mod, target, context)?
        else {
            return Err(SemaError::UnresolvedSymbol {
                module: self.symtab.module(caller_mod).name.clone(),
                symbol: target.name.clone(),
                context: context.to_owned(),
            });
        };

        let Assignment::Type(ta) = self.symtab.assignment(loc) else {
            return Err(SemaError::UnresolvedSymbol {
                module: self.symtab.module(caller_mod).name.clone(),
                symbol: target.name.clone(),
                context: format!("expected parameterized type assignment in {context}"),
            });
        };

        let Some(formal_params) = &ta.params else {
            return Err(SemaError::ArityMismatch {
                template: ta.name.clone(),
                expected: 0,
                actual: actuals.params.len(),
            });
        };

        let (callee_env, param_keys, display_args) = bind_actual_parameters(
            self.symtab,
            &mut self.ioc_reg,
            loc.mod_idx,
            &ta.name,
            formal_params,
            caller_mod,
            caller_env,
            actuals,
        )?;

        let cap_override = self.current_path_cap();
        let outer_constraints_key = if outer_constraints.is_empty() {
            None
        } else {
            let parts: Vec<String> = outer_constraints
                .iter()
                .map(|(m, c, e)| {
                    let env_key: Vec<(&String, String)> = e
                        .iter()
                        .map(|(k, v)| (k, v.canonical_key_str()))
                        .collect();
                    format!("{m}:{c:?}:{env_key:?}")
                })
                .collect();
            Some(parts.join("|"))
        };
        let mono_key = MonoKey {
            loc,
            args: param_keys,
            cap_override,
            outer_constraints_key,
        };
        let display_name = format!("{}<{}>", ta.name, display_args.join(","));

        match self.mono.probe(&mono_key, &ta.name)? {
            MonoLookup::Existing(existing) => Ok(existing),
            MonoLookup::NeedsLowering => {
                let tid = match target_slot {
                    Some(slot) if !outer_constraints.is_empty() => slot,
                    _ => {
                        let mod_name = self.symtab.module(loc.mod_idx).name.clone();
                        self.alloc_type_slot(&display_name, &mod_name)
                    }
                };
                self.mono.begin(mono_key, display_name.clone(), tid);

                // Named parameterized type assignment starts a fresh lexical enclosing stack
                // (X.682 §10.10), while preserving cap_override through path_stack.
                let saved_enclosing = std::mem::take(&mut self.enclosing_stack);
                let saved_member_idx = self.current_member_idx.take();
                let res = self.lower_type_into_slot(
                    tid,
                    loc.mod_idx,
                    &ta.ty,
                    &callee_env,
                    outer_constraints,
                    &display_name,
                );
                self.enclosing_stack = saved_enclosing;
                self.current_member_idx = saved_member_idx;
                self.mono.end();
                res?;
                Ok(tid)
            }
        }
    }

    /// Lowers `ty` (plus any inherited `extra_constraints` applied AFTER `ty.constraints`) directly
    /// into the pre-allocated slot `slot_tid`.
    fn lower_type_into_slot(
        &mut self,
        slot_tid: TypeId,
        mod_idx: ModIdx,
        ty: &Type,
        env: &ParamEnv,
        extra_constraints: &[(ModIdx, Constraint, ParamEnv)],
        type_name: &str,
    ) -> Result<(), SemaError> {
        // Combine constraints in outer-after-inner order: ty.constraints first, then extra_constraints.
        let mut all_constraints: Vec<(ModIdx, Constraint, ParamEnv)> =
            Vec::with_capacity(ty.constraints.len() + extra_constraints.len());
        for c in &ty.constraints {
            all_constraints.push((mod_idx, c.clone(), env.clone()));
        }
        all_constraints.extend(extra_constraints.iter().cloned());

        match &ty.kind {
            TypeKind::Tagged { inner, .. } | TypeKind::EncodingPrefixed { inner, .. } => {
                self.lower_type_into_slot(
                    slot_tid,
                    mod_idx,
                    inner,
                    env,
                    &all_constraints,
                    type_name,
                )
            }
            TypeKind::Boolean => {
                let mut aper = AperTypeDesc::new_primitive(IrTypeKind::Boolean, AperRegime::None);
                aper.fixed_bit_width = 1;
                aper.bit_width = 1;
                aper.storage_repr = StorageRepr::InlineScalar.as_u8();
                let mut uper = UperTypeDesc::new_primitive(IrTypeKind::Boolean, UperRegime::None);
                uper.fixed_bit_width = 1;
                uper.bit_width = 1;
                uper.storage_repr = StorageRepr::InlineScalar.as_u8();
                self.set_slot(slot_tid, aper, uper);
                Ok(())
            }
            TypeKind::Null => {
                let mut aper = AperTypeDesc::new_primitive(IrTypeKind::Null, AperRegime::None);
                aper.flags = TypeFlags::IS_EMPTY_PDU;
                aper.storage_repr = StorageRepr::InlineScalar.as_u8();
                let mut uper = UperTypeDesc::new_primitive(IrTypeKind::Null, UperRegime::None);
                uper.flags = TypeFlags::IS_EMPTY_PDU;
                uper.storage_repr = StorageRepr::InlineScalar.as_u8();
                self.set_slot(slot_tid, aper, uper);
                Ok(())
            }
            TypeKind::Integer { named_numbers } => {
                self.lower_integer(slot_tid, &all_constraints, named_numbers, type_name)
            }
            TypeKind::Enumerated(en) => self.lower_enumerated(slot_tid, mod_idx, en, env, type_name),
            TypeKind::BitString { named_bits } => {
                self.lower_bit_string(slot_tid, &all_constraints, !named_bits.is_empty(), type_name)
            }
            TypeKind::OctetString => self.lower_octet_string(slot_tid, &all_constraints, type_name),
            TypeKind::RestrictedString(sk) => {
                self.lower_restricted_string(slot_tid, *sk, &all_constraints, type_name)
            }
            TypeKind::ObjectIdentifier => {
                self.lower_unconstrained_blob(slot_tid, IrTypeKind::ObjectIdentifier);
                Ok(())
            }
            TypeKind::RelativeOid | TypeKind::OidIri | TypeKind::RelativeOidIri => {
                self.lower_unconstrained_blob(slot_tid, IrTypeKind::RelativeOid);
                Ok(())
            }
            TypeKind::Real => {
                self.lower_unconstrained_blob(slot_tid, IrTypeKind::Real);
                Ok(())
            }
            TypeKind::External | TypeKind::EmbeddedPdv | TypeKind::CharacterString => {
                self.lower_unconstrained_blob(slot_tid, IrTypeKind::External);
                Ok(())
            }
            TypeKind::Sequence(lists) => {
                self.lower_struct(slot_tid, mod_idx, lists, env, false, type_name)
            }
            TypeKind::Set(lists) => {
                self.lower_struct(slot_tid, mod_idx, lists, env, true, type_name)
            }
            TypeKind::SequenceOf(sof) => {
                self.lower_sequence_of(slot_tid, mod_idx, sof, env, &all_constraints, false, type_name)
            }
            TypeKind::SetOf(sof) => {
                self.lower_sequence_of(slot_tid, mod_idx, sof, env, &all_constraints, true, type_name)
            }
            TypeKind::Choice(alts) => self.lower_choice(slot_tid, mod_idx, alts, env, type_name),
            TypeKind::Selection {
                identifier,
                choice_type,
            } => self.lower_selection(
                slot_tid,
                mod_idx,
                identifier,
                choice_type,
                env,
                &all_constraints,
                type_name,
            ),
            TypeKind::InstanceOf { .. } => self.lower_instance_of(slot_tid),
            TypeKind::Defined { target, params } => {
                if let Some(actuals) = params {
                    let target_slot = if !all_constraints.is_empty() {
                        Some(slot_tid)
                    } else {
                        None
                    };
                    let target_tid = self.instantiate_parameterized(
                        mod_idx,
                        target,
                        actuals,
                        env,
                        &all_constraints,
                        target_slot,
                        type_name,
                    )?;
                    if target_tid != slot_tid {
                        self.emit_alias(slot_tid, target_tid);
                    }
                    return Ok(());
                }

                // Check X.683 dummy parameter environment first.
                if target.module.is_none() {
                    if let Some(ResolvedParam::Type {
                        mod_idx: p_mod,
                        ty: p_ty,
                        env: p_env,
                        ..
                    }) = env.get(&target.name).cloned()
                    {
                        return self.lower_type_into_slot(
                            slot_tid,
                            p_mod,
                            &p_ty,
                            &p_env,
                            &all_constraints,
                            type_name,
                        );
                    }
                }

                let ResolvedSymbol::Assignment(loc) =
                    self.symtab.resolve(mod_idx, target, type_name)?
                else {
                    return Err(SemaError::UnresolvedSymbol {
                        module: self.symtab.module(mod_idx).name.clone(),
                        symbol: target.name.clone(),
                        context: type_name.to_owned(),
                    });
                };

                match self.symtab.assignment(loc) {
                    Assignment::Type(ta) => {
                        if ta.params.is_some() {
                            return Err(SemaError::ArityMismatch {
                                template: ta.name.clone(),
                                expected: ta.params.as_ref().map_or(0, |p| p.params.len()),
                                actual: 0,
                            });
                        }
                        // Unwrap primitive alias chains directly so `PLMNidentity ::= TBCD-STRING`
                        // gets concrete `OctetString` + `InlineBytes` with zero alias hops!
                        let empty_env = ParamEnv::new();
                        if self.is_direct_primitive_target(loc) {
                            return self.lower_type_into_slot(
                                slot_tid,
                                loc.mod_idx,
                                &ta.ty,
                                &empty_env,
                                &all_constraints,
                                type_name,
                            );
                        }
                        if all_constraints.is_empty() && self.current_path_cap().is_none() {
                            if let Some(&target_tid) = self.named_types.get(&loc) {
                                self.emit_alias(slot_tid, target_tid);
                                return Ok(());
                            }
                        }
                        // Constrained alias of a composite (e.g. constrained SEQUENCE OF) or path-capped alias:
                        self.lower_type_into_slot(
                            slot_tid,
                            loc.mod_idx,
                            &ta.ty,
                            &empty_env,
                            &all_constraints,
                            type_name,
                        )
                    }
                    Assignment::ValueSetOrObjectSet(sa) => {
                        let empty_env = ParamEnv::new();
                        let mut vs_constraints = Vec::new();
                        if let SetAssignmentBody::ValueSet { spec, .. } = &sa.body {
                            vs_constraints.push((
                                loc.mod_idx,
                                Constraint {
                                    spec: ConstraintSpec::Subtype(spec.clone()),
                                    exception: None,
                                    span: spec.span,
                                },
                                empty_env.clone(),
                            ));
                        }
                        vs_constraints.extend(all_constraints);
                        self.lower_type_into_slot(
                            slot_tid,
                            loc.mod_idx,
                            &sa.governor,
                            &empty_env,
                            &vs_constraints,
                            type_name,
                        )
                    }
                    _ => Err(SemaError::UnresolvedSymbol {
                        module: self.symtab.module(mod_idx).name.clone(),
                        symbol: target.name.clone(),
                        context: format!("expected type assignment in {type_name}"),
                    }),
                }
            }
            TypeKind::ObjectClassField {
                target,
                field_path,
                ..
            } => self.lower_object_class_field(
                slot_tid,
                mod_idx,
                target,
                field_path,
                env,
                &all_constraints,
                type_name,
            ),
        }
    }

    /// Returns `true` if `loc` resolves (non-cyclically) to a primitive leaf type rather than a
    /// composite `SEQUENCE`/`SET`/`CHOICE`/`SEQUENCE OF`.
    fn is_direct_primitive_target(&self, start: SymbolLoc) -> bool {
        let mut cur = start;
        let mut visited = HashSet::new();
        while visited.insert(cur) {
            let Assignment::Type(ta) = self.symtab.assignment(cur) else {
                return false;
            };
            if ta.params.is_some() {
                return false;
            }
            let mut inner_ty = &ta.ty;
            while let TypeKind::Tagged { inner, .. } | TypeKind::EncodingPrefixed { inner, .. } =
                &inner_ty.kind
            {
                inner_ty = inner;
            }
            match &inner_ty.kind {
                TypeKind::Boolean
                | TypeKind::Null
                | TypeKind::Integer { .. }
                | TypeKind::BitString { .. }
                | TypeKind::OctetString
                | TypeKind::RestrictedString(_)
                | TypeKind::ObjectIdentifier
                | TypeKind::RelativeOid
                | TypeKind::OidIri
                | TypeKind::RelativeOidIri
                | TypeKind::Real
                | TypeKind::External
                | TypeKind::EmbeddedPdv
                | TypeKind::CharacterString => return true,
                TypeKind::Defined {
                    target,
                    params: None,
                } => {
                    if let Ok(ResolvedSymbol::Assignment(next)) =
                        self.symtab.resolve(cur.mod_idx, target, &ta.name)
                    {
                        cur = next;
                    } else {
                        return false;
                    }
                }
                _ => return false,
            }
        }
        false
    }

    fn emit_alias(&mut self, slot_tid: TypeId, target_tid: TypeId) {
        let mut aper = AperTypeDesc::new_primitive(IrTypeKind::Alias, AperRegime::None);
        aper.payload_start = target_tid.as_u32();
        let mut uper = UperTypeDesc::new_primitive(IrTypeKind::Alias, UperRegime::None);
        uper.payload_start = target_tid.as_u32();
        self.set_slot(slot_tid, aper, uper);
    }

    fn lower_unconstrained_blob(&mut self, slot_tid: TypeId, kind: IrTypeKind) {
        let mut aper = AperTypeDesc::new_primitive(kind, AperRegime::VariableUnconstrained);
        aper.flags = TypeFlags::ALIGN_BEFORE | TypeFlags::ALIGN_PAYLOAD;
        aper.storage_repr = StorageRepr::BorrowedSlice.as_u8();
        let mut uper = UperTypeDesc::new_primitive(kind, UperRegime::VariableUnconstrained);
        uper.storage_repr = StorageRepr::BorrowedSlice.as_u8();
        self.set_slot(slot_tid, aper, uper);
    }

    fn lower_integer(
        &mut self,
        slot_tid: TypeId,
        constraints: &[(ModIdx, Constraint, ParamEnv)],
        named_numbers: &[NamedNumber],
        type_name: &str,
    ) -> Result<(), SemaError> {
        let refs: Vec<_> = constraints.iter().map(|(m, c, e)| (*m, c, e)).collect();
        let eff = compute_effective_int_constraint(self.symtab, &refs, named_numbers, type_name)?;
        let ext_flag = if eff.extensible {
            TypeFlags::EXTENSIBLE
        } else {
            TypeFlags::NONE
        };

        let mut aper = AperTypeDesc::new_primitive(IrTypeKind::Integer, AperRegime::Unconstrained);
        let mut uper = UperTypeDesc::new_primitive(IrTypeKind::Integer, UperRegime::Unconstrained);
        aper.storage_repr = StorageRepr::InlineScalar.as_u8();
        uper.storage_repr = StorageRepr::InlineScalar.as_u8();

        match (eff.lb, eff.ub) {
            (Some(lb), Some(ub)) => {
                let span: u128 = ub.abs_diff(lb);
                let range_opt: Option<u128> = span.checked_add(1);

                // Inline lb/range when lb fits in i64 and range < u32::MAX; else WideRangeEntry.
                let fits_inline = lb >= i128::from(i64::MIN)
                    && lb <= i128::from(i64::MAX)
                    && range_opt.is_some_and(|r| r < u128::from(u32::MAX));

                let (lb_i64, range_u32, payload_start) = if fits_inline {
                    (lb as i64, range_opt.unwrap() as u32, NO_PAYLOAD)
                } else {
                    let wide_id = self.tables.wide_ranges.len() as u32;
                    self.tables.wide_ranges.push(WideRangeEntry { lb, ub });
                    (
                        lb.clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64,
                        u32::MAX,
                        wide_id,
                    )
                };

                aper.lb_or_aux = lb_i64;
                aper.range_or_ub = range_u32;
                aper.payload_start = payload_start;

                uper.lb_or_aux = lb_i64;
                uper.range_or_ub = range_u32;
                uper.payload_start = payload_start;

                // APER Constrained Whole Number regimes (X.691 §11.5.7):
                match range_opt {
                    Some(1) => {
                        aper.aper_regime = AperRegime::ZeroBits.as_u8();
                        aper.bit_width = 0;
                        aper.fixed_bit_width = 0;
                        aper.flags = ext_flag
                            | if !eff.extensible {
                                TypeFlags::IS_EMPTY_PDU
                            } else {
                                TypeFlags::NONE
                            };
                    }
                    Some(r @ 2..=255) => {
                        let bw = ceil_log2_u128(r);
                        aper.aper_regime = AperRegime::ConstrainedBitField.as_u8();
                        aper.bit_width = bw;
                        aper.fixed_bit_width = if !eff.extensible { u16::from(bw) } else { 0 };
                        aper.flags = ext_flag;
                    }
                    Some(256) => {
                        aper.aper_regime = AperRegime::OneOctetAligned.as_u8();
                        aper.bit_width = 8;
                        aper.flags = ext_flag | TypeFlags::ALIGN_BEFORE;
                    }
                    Some(257..=65_536) => {
                        aper.aper_regime = AperRegime::TwoOctetAligned.as_u8();
                        aper.bit_width = 16;
                        aper.flags = ext_flag | TypeFlags::ALIGN_BEFORE;
                    }
                    _ => {
                        let bits = if span == 0 {
                            0
                        } else {
                            (128 - span.leading_zeros()) as u8
                        };
                        let max_octets = if bits == 0 { 1 } else { bits.div_ceil(8) };
                        aper.aper_regime = AperRegime::IndefiniteAligned.as_u8();
                        aper.bit_width = max_octets;
                        aper.flags = ext_flag | TypeFlags::ALIGN_PAYLOAD;
                    }
                }

                // UPER Constrained Whole Number regimes (X.691 §11.5.6 — NO 64K ceiling!):
                match range_opt {
                    Some(1) => {
                        uper.uper_regime = UperRegime::ZeroBits.as_u8();
                        uper.bit_width = 0;
                        uper.fixed_bit_width = 0;
                        uper.flags = ext_flag
                            | if !eff.extensible {
                                TypeFlags::IS_EMPTY_PDU
                            } else {
                                TypeFlags::NONE
                            };
                    }
                    _ => {
                        let bw = (128 - span.leading_zeros()) as u8;
                        uper.uper_regime = UperRegime::ConstrainedBitField.as_u8();
                        uper.bit_width = bw;
                        uper.fixed_bit_width = if !eff.extensible { u16::from(bw) } else { 0 };
                        uper.flags = ext_flag;
                    }
                }
            }
            (Some(lb), None) => {
                // Semi-constrained (lb..MAX) (X.691 §11.7)
                let (lb_i64, payload_start) = if lb >= i128::from(i64::MIN) && lb <= i128::from(i64::MAX) {
                    (lb as i64, NO_PAYLOAD)
                } else {
                    let wide_id = self.tables.wide_ranges.len() as u32;
                    self.tables.wide_ranges.push(WideRangeEntry {
                        lb,
                        ub: i128::MAX,
                    });
                    (
                        lb.clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64,
                        wide_id,
                    )
                };
                aper.aper_regime = AperRegime::SemiConstrained.as_u8();
                aper.lb_or_aux = lb_i64;
                aper.payload_start = payload_start;
                aper.flags = ext_flag | TypeFlags::ALIGN_BEFORE | TypeFlags::ALIGN_PAYLOAD;

                uper.uper_regime = UperRegime::SemiConstrained.as_u8();
                uper.lb_or_aux = lb_i64;
                uper.payload_start = payload_start;
                uper.flags = ext_flag;
            }
            (None, _) => {
                // Unconstrained (`INTEGER` or `INTEGER (MIN..ub)`) (X.691 §11.8)
                aper.aper_regime = AperRegime::Unconstrained.as_u8();
                aper.flags = ext_flag | TypeFlags::ALIGN_BEFORE | TypeFlags::ALIGN_PAYLOAD;

                uper.uper_regime = UperRegime::Unconstrained.as_u8();
                uper.flags = ext_flag;
            }
        }

        self.set_slot(slot_tid, aper, uper);
        Ok(())
    }

    fn lower_enumerated(
        &mut self,
        slot_tid: TypeId,
        mod_idx: ModIdx,
        en: &crate::ast::EnumeratedType,
        env: &ParamEnv,
        type_name: &str,
    ) -> Result<(), SemaError> {
        let resolved = resolve_enumerated(self.symtab, mod_idx, type_name, en, env)?;
        let start = self.tables.enum_values.len() as u32;
        let root_count = resolved.root.len();
        let ext_count = resolved.additional.len();

        for item in resolved.root.iter().chain(resolved.additional.iter()) {
            self.tables.enum_values.push(EnumValueEntry {
                value: item.value,
                wire_index: item.wire_index,
                is_extension: u8::from(item.is_extension),
                _pad: [0; 3],
            });
            if self.tables.debug.is_some() {
                let sid = self.intern_str(&item.name);
                if let Some(debug) = self.tables.debug.as_mut() {
                    debug.enum_names.push(sid);
                }
            }
        }

        let ext_flag = if resolved.extensible {
            TypeFlags::EXTENSIBLE
        } else {
            TypeFlags::NONE
        };

        let mut aper = AperTypeDesc::new_primitive(IrTypeKind::Enumerated, AperRegime::ZeroBits);
        aper.payload_start = start;
        aper.payload_count = root_count as u16;
        aper.ext_count = ext_count as u16;
        aper.range_or_ub = root_count as u32;
        aper.storage_repr = StorageRepr::InlineScalar.as_u8();

        let mut uper = UperTypeDesc::new_primitive(IrTypeKind::Enumerated, UperRegime::ZeroBits);
        uper.payload_start = start;
        uper.payload_count = root_count as u16;
        uper.ext_count = ext_count as u16;
        uper.range_or_ub = root_count as u32;
        uper.storage_repr = StorageRepr::InlineScalar.as_u8();

        match root_count {
            0 | 1 => {
                aper.aper_regime = AperRegime::ZeroBits.as_u8();
                aper.flags = ext_flag
                    | if !resolved.extensible {
                        TypeFlags::IS_EMPTY_PDU
                    } else {
                        TypeFlags::NONE
                    };
                uper.uper_regime = UperRegime::ZeroBits.as_u8();
                uper.flags = aper.flags;
            }
            n @ 2..=255 => {
                let bw = ceil_log2_u128(n as u128);
                aper.aper_regime = AperRegime::ConstrainedBitField.as_u8();
                aper.bit_width = bw;
                aper.fixed_bit_width = if !resolved.extensible { u16::from(bw) } else { 0 };
                aper.flags = ext_flag;

                uper.uper_regime = UperRegime::ConstrainedBitField.as_u8();
                uper.bit_width = bw;
                uper.fixed_bit_width = if !resolved.extensible { u16::from(bw) } else { 0 };
                uper.flags = ext_flag;
            }
            256 => {
                aper.aper_regime = AperRegime::OneOctetAligned.as_u8();
                aper.bit_width = 8;
                aper.flags = ext_flag | TypeFlags::ALIGN_BEFORE;

                uper.uper_regime = UperRegime::ConstrainedBitField.as_u8();
                uper.bit_width = 8;
                uper.fixed_bit_width = if !resolved.extensible { 8 } else { 0 };
                uper.flags = ext_flag;
            }
            n => {
                let bw = ceil_log2_u128(n as u128);
                aper.aper_regime = AperRegime::TwoOctetAligned.as_u8();
                aper.bit_width = 16;
                aper.flags = ext_flag | TypeFlags::ALIGN_BEFORE;

                uper.uper_regime = UperRegime::ConstrainedBitField.as_u8();
                uper.bit_width = bw;
                uper.fixed_bit_width = if !resolved.extensible { u16::from(bw) } else { 0 };
                uper.flags = ext_flag;
            }
        }

        self.set_slot(slot_tid, aper, uper);
        Ok(())
    }

    fn lower_bit_string(
        &mut self,
        slot_tid: TypeId,
        constraints: &[(ModIdx, Constraint, ParamEnv)],
        has_named_bits: bool,
        type_name: &str,
    ) -> Result<(), SemaError> {
        let refs: Vec<_> = constraints.iter().map(|(m, c, e)| (*m, c, e)).collect();
        let eff = compute_effective_size_constraint(self.symtab, &refs, type_name)?;
        let contained = find_containing_type(&refs).map(|(m, t, e)| (m, t.clone(), e.clone()));

        let contained_tid = if let Some((c_mod, c_ty, c_env)) = contained {
            let guard = self.mono.push_guard();
            let res = self.lower_type_expr(c_mod, &c_ty, &c_env, type_name);
            self.mono.pop_guard(guard);
            Some(res?)
        } else {
            None
        };

        let mut base_flags = TypeFlags::NONE;
        if eff.extensible {
            base_flags |= TypeFlags::EXTENSIBLE;
        }
        if eff.has_size {
            base_flags |= TypeFlags::HAS_SIZE_CONSTRAINT;
        }
        if has_named_bits {
            base_flags |= TypeFlags::HAS_NAMED_BITS;
        }
        if contained_tid.is_some() {
            base_flags |= TypeFlags::CONTAINING_BITSTR;
        }

        let lb_i64 = eff.lb.unwrap_or(0).min(i64::MAX as u128) as i64;
        let ub_u32 = eff
            .ub
            .and_then(|u| u32::try_from(u).ok())
            .unwrap_or(u32::MAX);
        let payload_start = contained_tid.map_or(NO_PAYLOAD, |t| t.as_u32());

        let is_fixed = eff.has_size && eff.lb == eff.ub && eff.ub.is_some_and(|u| u < 65_536);
        let storage = if is_fixed && !eff.extensible && eff.ub.unwrap() <= 128 && contained_tid.is_none() {
            // AGENTS.md §4.1: Fixed BIT STRING (SIZE(k)) (k <= 128) -> InlineScalar!
            StorageRepr::InlineScalar
        } else {
            StorageRepr::BorrowedSlice
        };

        let mut aper = AperTypeDesc::new_primitive(IrTypeKind::BitString, AperRegime::VariableUnconstrained);
        aper.lb_or_aux = lb_i64;
        aper.range_or_ub = ub_u32;
        aper.payload_start = payload_start;
        aper.storage_repr = storage.as_u8();

        let mut uper = UperTypeDesc::new_primitive(IrTypeKind::BitString, UperRegime::VariableUnconstrained);
        uper.lb_or_aux = lb_i64;
        uper.range_or_ub = ub_u32;
        uper.payload_start = payload_start;
        uper.storage_repr = storage.as_u8();

        // APER BIT STRING regimes (X.691 §16.8–§16.11):
        if is_fixed {
            let ub = eff.ub.unwrap();
            if ub == 0 && !eff.extensible {
                aper.aper_regime = AperRegime::ZeroBits.as_u8();
                aper.flags = base_flags | TypeFlags::IS_EMPTY_PDU;
            } else if ub <= 16 {
                aper.aper_regime = AperRegime::FixedUnaligned.as_u8();
                aper.fixed_bit_width = if !eff.extensible { ub as u16 } else { 0 };
                aper.flags = base_flags;
            } else {
                aper.aper_regime = AperRegime::FixedAligned.as_u8();
                aper.fixed_bit_width = if !eff.extensible { ub as u16 } else { 0 };
                aper.flags = base_flags | TypeFlags::ALIGN_PAYLOAD;
            }
        } else if eff.has_size && eff.ub.is_some_and(|u| u < 65_536) {
            let lb = eff.lb.unwrap_or(0);
            let ub = eff.ub.unwrap();
            let len_range = ub - lb + 1;
            aper.aper_regime = AperRegime::VariableConstrained.as_u8();
            aper.flags = base_flags
                | TypeFlags::ALIGN_PAYLOAD
                | if len_range >= 256 {
                    TypeFlags::ALIGN_BEFORE
                } else {
                    TypeFlags::NONE
                };
        } else {
            aper.aper_regime = AperRegime::VariableUnconstrained.as_u8();
            aper.flags = base_flags | TypeFlags::ALIGN_BEFORE | TypeFlags::ALIGN_PAYLOAD;
        }

        // UPER BIT STRING regimes (X.691 §16, §11.1.3.2):
        if contained_tid.is_some() {
            uper.uper_regime = UperRegime::ContainingBitString.as_u8();
            uper.flags = base_flags;
            uper.simd_op_hint = SimdOpHint::UnalignedBitCopy.as_u8();
        } else if is_fixed {
            let ub = eff.ub.unwrap();
            if ub == 0 && !eff.extensible {
                uper.uper_regime = UperRegime::ZeroBits.as_u8();
                uper.flags = base_flags | TypeFlags::IS_EMPTY_PDU;
            } else {
                uper.uper_regime = UperRegime::FixedSize.as_u8();
                uper.fixed_bit_width = if !eff.extensible { ub as u16 } else { 0 };
                uper.flags = base_flags;
                if ub > 64 {
                    uper.simd_op_hint = SimdOpHint::UnalignedBitCopy.as_u8();
                }
            }
        } else if eff.has_size && eff.ub.is_some_and(|u| u < 65_536) {
            uper.uper_regime = UperRegime::VariableConstrained.as_u8();
            uper.flags = base_flags;
            uper.simd_op_hint = SimdOpHint::UnalignedBitCopy.as_u8();
        } else {
            uper.uper_regime = UperRegime::VariableUnconstrained.as_u8();
            uper.flags = base_flags;
            uper.simd_op_hint = SimdOpHint::UnalignedBitCopy.as_u8();
        }

        self.set_slot(slot_tid, aper, uper);
        Ok(())
    }

    fn lower_octet_string(
        &mut self,
        slot_tid: TypeId,
        constraints: &[(ModIdx, Constraint, ParamEnv)],
        type_name: &str,
    ) -> Result<(), SemaError> {
        let refs: Vec<_> = constraints.iter().map(|(m, c, e)| (*m, c, e)).collect();
        let eff = compute_effective_size_constraint(self.symtab, &refs, type_name)?;
        let contained = find_containing_type(&refs).map(|(m, t, e)| (m, t.clone(), e.clone()));

        let contained_tid = if let Some((c_mod, c_ty, c_env)) = contained {
            let guard = self.mono.push_guard();
            let res = self.lower_type_expr(c_mod, &c_ty, &c_env, type_name);
            self.mono.pop_guard(guard);
            Some(res?)
        } else {
            None
        };

        let mut base_flags = TypeFlags::NONE;
        if eff.extensible {
            base_flags |= TypeFlags::EXTENSIBLE;
        }
        if eff.has_size {
            base_flags |= TypeFlags::HAS_SIZE_CONSTRAINT;
        }

        let lb_i64 = eff.lb.unwrap_or(0).min(i64::MAX as u128) as i64;
        let ub_u32 = eff
            .ub
            .and_then(|u| u32::try_from(u).ok())
            .unwrap_or(u32::MAX);
        let payload_start = contained_tid.map_or(NO_PAYLOAD, |t| t.as_u32());

        let is_fixed = eff.has_size && eff.lb == eff.ub && eff.ub.is_some_and(|u| u < 65_536);
        let storage = if is_fixed && !eff.extensible && eff.ub.unwrap() <= 16 && contained_tid.is_none() {
            // AGENTS.md §4.1: Fixed OCTET STRING (SIZE(n)) (n <= 16) -> InlineBytes (PLMNidentity, TAC)!
            StorageRepr::InlineBytes
        } else {
            StorageRepr::BorrowedSlice
        };

        let mut aper = AperTypeDesc::new_primitive(IrTypeKind::OctetString, AperRegime::VariableUnconstrained);
        aper.lb_or_aux = lb_i64;
        aper.range_or_ub = ub_u32;
        aper.payload_start = payload_start;
        aper.storage_repr = storage.as_u8();

        let mut uper = UperTypeDesc::new_primitive(IrTypeKind::OctetString, UperRegime::VariableUnconstrained);
        uper.lb_or_aux = lb_i64;
        uper.range_or_ub = ub_u32;
        uper.payload_start = payload_start;
        uper.storage_repr = storage.as_u8();

        // APER OCTET STRING regimes (X.691 §17.5–§17.8):
        if is_fixed {
            let ub = eff.ub.unwrap();
            let bits = (ub * 8).min(u128::from(u16::MAX)) as u16;
            if ub == 0 && !eff.extensible {
                aper.aper_regime = AperRegime::ZeroBits.as_u8();
                aper.flags = base_flags | TypeFlags::IS_EMPTY_PDU;
            } else if ub <= 2 {
                aper.aper_regime = AperRegime::FixedUnaligned.as_u8();
                aper.fixed_bit_width = if !eff.extensible { bits } else { 0 };
                aper.flags = base_flags;
            } else {
                aper.aper_regime = AperRegime::FixedAligned.as_u8();
                aper.fixed_bit_width = if !eff.extensible && ub * 8 <= u128::from(u16::MAX) {
                    bits
                } else {
                    0
                };
                aper.flags = base_flags | TypeFlags::ALIGN_PAYLOAD;
            }
        } else if eff.has_size && eff.ub.is_some_and(|u| u < 65_536) {
            let lb = eff.lb.unwrap_or(0);
            let ub = eff.ub.unwrap();
            let len_range = ub - lb + 1;
            aper.aper_regime = AperRegime::VariableConstrained.as_u8();
            aper.flags = base_flags
                | TypeFlags::ALIGN_PAYLOAD
                | if len_range >= 256 {
                    TypeFlags::ALIGN_BEFORE
                } else {
                    TypeFlags::NONE
                };
        } else {
            aper.aper_regime = AperRegime::VariableUnconstrained.as_u8();
            aper.flags = base_flags | TypeFlags::ALIGN_BEFORE | TypeFlags::ALIGN_PAYLOAD;
        }

        // UPER OCTET STRING regimes (X.691 §17):
        if is_fixed {
            let ub = eff.ub.unwrap();
            if ub == 0 && !eff.extensible {
                uper.uper_regime = UperRegime::ZeroBits.as_u8();
                uper.flags = base_flags | TypeFlags::IS_EMPTY_PDU;
            } else {
                uper.uper_regime = UperRegime::FixedSize.as_u8();
                uper.fixed_bit_width = if !eff.extensible && ub * 8 <= u128::from(u16::MAX) {
                    (ub * 8) as u16
                } else {
                    0
                };
                uper.flags = base_flags;
                if ub > 2 {
                    uper.simd_op_hint = SimdOpHint::UnalignedBitCopy.as_u8();
                }
            }
        } else if eff.has_size && eff.ub.is_some_and(|u| u < 65_536) {
            uper.uper_regime = UperRegime::VariableConstrained.as_u8();
            uper.flags = base_flags;
            uper.simd_op_hint = SimdOpHint::UnalignedBitCopy.as_u8();
        } else {
            uper.uper_regime = UperRegime::VariableUnconstrained.as_u8();
            uper.flags = base_flags;
            uper.simd_op_hint = SimdOpHint::UnalignedBitCopy.as_u8();
        }

        self.set_slot(slot_tid, aper, uper);
        Ok(())
    }

    fn lower_restricted_string(
        &mut self,
        slot_tid: TypeId,
        sk: RestrictedStringKind,
        constraints: &[(ModIdx, Constraint, ParamEnv)],
        type_name: &str,
    ) -> Result<(), SemaError> {
        let ir_kind = match sk {
            RestrictedStringKind::NumericString => IrTypeKind::NumericString,
            RestrictedStringKind::PrintableString => IrTypeKind::PrintableString,
            RestrictedStringKind::VisibleString | RestrictedStringKind::Iso646String => {
                IrTypeKind::VisibleString
            }
            RestrictedStringKind::Ia5String => IrTypeKind::IA5String,
            RestrictedStringKind::BmpString => IrTypeKind::BmpString,
            RestrictedStringKind::UniversalString => IrTypeKind::UniversalString,
            RestrictedStringKind::Utf8String => IrTypeKind::Utf8String,
            _ => IrTypeKind::OtherString,
        };

        // X.691 §10.3.7 & §30.6: Non-known-multiplier strings (UTF8String, GeneralString, etc.)
        // have ZERO PER-visible constraints!
        if !ir_kind.is_known_multiplier_string() {
            self.lower_unconstrained_blob(slot_tid, ir_kind);
            return Ok(());
        }

        let refs: Vec<_> = constraints.iter().map(|(m, c, e)| (*m, c, e)).collect();
        let eff_size = compute_effective_size_constraint(self.symtab, &refs, type_name)?;
        let eff_alpha = compute_effective_alphabet(ir_kind, &refs);

        let payload_start = if let Some(chars) = eff_alpha.custom_chars {
            let chars_start = self.tables.alphabet_chars.len() as u32;
            let char_count = chars.len() as u32;
            self.tables.alphabet_chars.extend(chars);
            let alpha_id = self.tables.alphabets.len() as u32;
            self.tables.alphabets.push(AlphabetEntry {
                chars_start,
                char_count,
                aper_bits: eff_alpha.aper_bits,
                uper_bits: eff_alpha.uper_bits,
                compacted: eff_alpha.compacted,
                _pad: 0,
                max_code: eff_alpha.max_code,
            });
            alpha_id
        } else {
            NO_PAYLOAD
        };

        let mut base_flags = TypeFlags::NONE;
        if eff_size.extensible {
            base_flags |= TypeFlags::EXTENSIBLE;
        }
        if eff_size.has_size {
            base_flags |= TypeFlags::HAS_SIZE_CONSTRAINT;
        }

        let aper_compact = if (eff_alpha.compacted & AlphabetCompactFlags::APER) != 0 {
            TypeFlags::COMPACT_ALPHA
        } else {
            TypeFlags::NONE
        };
        let uper_compact = if (eff_alpha.compacted & AlphabetCompactFlags::UPER) != 0 {
            TypeFlags::COMPACT_ALPHA
        } else {
            TypeFlags::NONE
        };

        let lb_i64 = eff_size.lb.unwrap_or(0).min(i64::MAX as u128) as i64;
        let ub_u32 = eff_size
            .ub
            .and_then(|u| u32::try_from(u).ok())
            .unwrap_or(u32::MAX);
        let is_fixed = eff_size.has_size
            && eff_size.lb == eff_size.ub
            && eff_size.ub.is_some_and(|u| u < 65_536);

        let mut aper = AperTypeDesc::new_primitive(ir_kind, AperRegime::VariableUnconstrained);
        aper.lb_or_aux = lb_i64;
        aper.range_or_ub = ub_u32;
        aper.payload_start = payload_start;
        aper.bit_width = eff_alpha.aper_bits;
        aper.storage_repr = StorageRepr::BorrowedSlice.as_u8();
        aper.simd_op_hint = SimdOpHint::RestrictedStringPack.as_u8();

        let mut uper = UperTypeDesc::new_primitive(ir_kind, UperRegime::VariableUnconstrained);
        uper.lb_or_aux = lb_i64;
        uper.range_or_ub = ub_u32;
        uper.payload_start = payload_start;
        uper.bit_width = eff_alpha.uper_bits;
        uper.storage_repr = StorageRepr::BorrowedSlice.as_u8();
        uper.simd_op_hint = SimdOpHint::RestrictedStringPack.as_u8();

        // APER known-multiplier string rules (X.691 §30.5.6–§30.5.7):
        // WATCH THE `== 16` BOUNDARY DIFFERENCE!
        // - Fixed (§30.5.6): aligned iff `aub * b_A > 16` (`== 16` is UNALIGNED!)
        // - Variable (§30.5.7): aligned iff `aub` unset OR `aub * b_A >= 16` (`== 16` IS ALIGNED!)
        let b_a = u128::from(eff_alpha.aper_bits);
        if is_fixed {
            let aub = eff_size.ub.unwrap();
            let total_bits = aub.saturating_mul(b_a);
            if aub == 0 && !eff_size.extensible {
                aper.aper_regime = AperRegime::ZeroBits.as_u8();
                aper.flags = base_flags | aper_compact | TypeFlags::IS_EMPTY_PDU;
            } else if total_bits <= 16 {
                aper.aper_regime = AperRegime::FixedUnaligned.as_u8();
                aper.fixed_bit_width = if !eff_size.extensible {
                    total_bits as u16
                } else {
                    0
                };
                aper.flags = base_flags | aper_compact;
            } else {
                aper.aper_regime = AperRegime::FixedAligned.as_u8();
                aper.fixed_bit_width = if !eff_size.extensible && total_bits <= u128::from(u16::MAX)
                {
                    total_bits as u16
                } else {
                    0
                };
                aper.flags = base_flags | aper_compact | TypeFlags::ALIGN_PAYLOAD;
            }
        } else if eff_size.has_size && eff_size.ub.is_some_and(|u| u < 65_536) {
            let lb = eff_size.lb.unwrap_or(0);
            let aub = eff_size.ub.unwrap();
            let len_range = aub - lb + 1;
            aper.aper_regime = AperRegime::VariableConstrained.as_u8();
            let align_payload = if aub.saturating_mul(b_a) >= 16 {
                TypeFlags::ALIGN_PAYLOAD
            } else {
                TypeFlags::NONE
            };
            let align_before = if len_range >= 256 {
                TypeFlags::ALIGN_BEFORE
            } else {
                TypeFlags::NONE
            };
            aper.flags = base_flags | aper_compact | align_before | align_payload;
        } else {
            aper.aper_regime = AperRegime::VariableUnconstrained.as_u8();
            aper.flags =
                base_flags | aper_compact | TypeFlags::ALIGN_BEFORE | TypeFlags::ALIGN_PAYLOAD;
        }

        // UPER known-multiplier string rules (X.691 §30.5):
        let b_u = u128::from(eff_alpha.uper_bits);
        if is_fixed {
            let aub = eff_size.ub.unwrap();
            let total_bits = aub.saturating_mul(b_u);
            if aub == 0 && !eff_size.extensible {
                uper.uper_regime = UperRegime::ZeroBits.as_u8();
                uper.flags = base_flags | uper_compact | TypeFlags::IS_EMPTY_PDU;
            } else {
                uper.uper_regime = UperRegime::FixedSize.as_u8();
                uper.fixed_bit_width = if !eff_size.extensible && total_bits <= u128::from(u16::MAX)
                {
                    total_bits as u16
                } else {
                    0
                };
                uper.flags = base_flags | uper_compact;
            }
        } else if eff_size.has_size && eff_size.ub.is_some_and(|u| u < 65_536) {
            uper.uper_regime = UperRegime::VariableConstrained.as_u8();
            uper.flags = base_flags | uper_compact;
        } else {
            uper.uper_regime = UperRegime::VariableUnconstrained.as_u8();
            uper.flags = base_flags | uper_compact;
        }

        self.set_slot(slot_tid, aper, uper);
        Ok(())
    }

    /// Lowers a `SEQUENCE` (`is_set == false`) or `SET` (`is_set == true`).
    fn lower_struct(
        &mut self,
        slot_tid: TypeId,
        mod_idx: ModIdx,
        lists: &ComponentTypeLists,
        env: &ParamEnv,
        is_set: bool,
        type_name: &str,
    ) -> Result<(), SemaError> {
        let mut root_comps = expand_component_list(
            self.symtab,
            mod_idx,
            type_name,
            is_set,
            &lists.root_before,
            env,
        )?;
        let root_after = expand_component_list(
            self.symtab,
            mod_idx,
            type_name,
            is_set,
            &lists.root_after,
            env,
        )?;
        root_comps.extend(root_after);

        // Determine AUTOMATIC TAGS applicability (X.680 §25.8):
        // applies when module has AUTOMATIC TAGS and NO root component has an explicit tag.
        let use_auto_tags = self.symtab.module(mod_idx).tag_default == TagDefault::Automatic
            && !root_comps.iter().any(|c| has_explicit_tag(&c.ty));

        let mut tagged_roots: Vec<(u32, usize, crate::sema::resolver::ScopedComponent)> = root_comps
            .into_iter()
            .enumerate()
            .map(|(idx, sc)| {
                let tag = compute_canonical_tag(
                    self.symtab,
                    sc.mod_idx,
                    &sc.ty,
                    &sc.env,
                    if use_auto_tags {
                        Some(idx as u32)
                    } else {
                        None
                    },
                );
                (tag, idx, sc)
            })
            .collect();

        // X.691 §10.2 & §21: SET root components are canonically sorted by outermost tag!
        if is_set {
            tagged_roots.sort_by_key(|(tag, orig_idx, _)| (*tag, *orig_idx));
        }

        // Build lexical EnclosingFrame for X.682 §10.10 `@` / `@.` resolution BEFORE lowering
        // any field types!
        let enclosing_fields: Vec<EnclosingField> = tagged_roots
            .iter()
            .enumerate()
            .map(|(member_idx, (_, _, sc))| EnclosingField {
                name: sc.name.clone(),
                member_idx,
                class_field: extract_class_field_name(&sc.ty),
            })
            .collect();
        self.enclosing_stack.push(EnclosingFrame::Struct {
            fields: enclosing_fields,
        });
        self.referenced_key_members.push(HashSet::new());

        let mut local_members: Vec<(MemberEntry, String)> = Vec::new();
        let mut root_preamble_count: usize = 0;

        // Lower root members.
        for (member_idx, (tag_canonical, _, sc)) in tagged_roots.into_iter().enumerate() {
            let mut flags = MemberFlags::NONE;
            let is_opt_or_def = match &sc.modifier {
                ComponentModifier::Required => false,
                ComponentModifier::Optional => {
                    flags |= MemberFlags::OPTIONAL;
                    true
                }
                ComponentModifier::Default(_) => {
                    flags |= MemberFlags::DEFAULT;
                    true
                }
            };
            if is_opt_or_def {
                root_preamble_count += 1;
            }
            if is_implicit_tag(self.symtab, sc.mod_idx, &sc.ty) {
                flags |= MemberFlags::IMPLICIT_TAG;
            }

            let saved_member_idx = self.current_member_idx.replace(member_idx);
            let guard = if is_opt_or_def {
                self.mono.push_guard()
            } else {
                None
            };
            self.path_stack.push(sc.name.clone());
            let field_tid_res = self.lower_type_expr(sc.mod_idx, &sc.ty, &sc.env, &sc.name);
            self.path_stack.pop();
            self.mono.pop_guard(guard);
            self.current_member_idx = saved_member_idx;
            let field_tid = field_tid_res?;

            let (extra_flags, default_or_ioc) = self.member_aux_from_type(field_tid);
            flags |= extra_flags;

            local_members.push((
                MemberEntry {
                    type_id: field_tid,
                    default_or_ioc,
                    tag_canonical,
                    flags,
                    ext_group_idx: NO_EXT_GROUP,
                },
                sc.name,
            ));
        }

        let root_count = local_members.len();
        let mut next_auto_tag = root_count as u32;

        // Pending ExtGroup descriptors whose `member_start` will be patched once we append
        // `local_members` contiguously to `self.tables.members`.
        struct PendingExtGroup {
            local_start: usize,
            member_count: u16,
            version: u16,
            preamble_bits: u16,
            flags: u16,
        }
        let mut pending_groups: Vec<PendingExtGroup> = Vec::new();

        // Lower extension additions (`ExtensionAddition::Component` and `[[ ... ]]` groups).
        // Extensions are guarded against infinite cycles (they are optional on the wire!).
        // Keep `enclosing_stack` and `referenced_key_members` active until ALL extension additions
        // have finished lowering so `{@key}` on extensions marks the key UNIQUE and computes the
        // exact `key_member_offset` relative to each extension member index.
        let ext_guard = self.mono.push_guard();
        for ext in &lists.extensions {
            match ext {
                ExtensionAddition::Component(comp) => {
                    let expanded = expand_component_list(
                        self.symtab,
                        mod_idx,
                        type_name,
                        is_set,
                        std::slice::from_ref(comp.as_ref()),
                        env,
                    )?;
                    for sc in expanded {
                        let ext_member_idx = local_members.len();
                        if let Some(EnclosingFrame::Struct { fields }) =
                            self.enclosing_stack.last_mut()
                        {
                            fields.push(EnclosingField {
                                name: sc.name.clone(),
                                member_idx: ext_member_idx,
                                class_field: extract_class_field_name(&sc.ty),
                            });
                        }
                        let tag_canonical = compute_canonical_tag(
                            self.symtab,
                            sc.mod_idx,
                            &sc.ty,
                            &sc.env,
                            if use_auto_tags {
                                let t = next_auto_tag;
                                next_auto_tag += 1;
                                Some(t)
                            } else {
                                None
                            },
                        );
                        let mut flags = MemberFlags::EXT_ADDITION;
                        match &sc.modifier {
                            ComponentModifier::Required => {}
                            ComponentModifier::Optional => flags |= MemberFlags::OPTIONAL,
                            ComponentModifier::Default(_) => flags |= MemberFlags::DEFAULT,
                        }
                        if is_implicit_tag(self.symtab, sc.mod_idx, &sc.ty) {
                            flags |= MemberFlags::IMPLICIT_TAG;
                        }
                        let saved_member_idx = self.current_member_idx.replace(ext_member_idx);
                        self.path_stack.push(sc.name.clone());
                        let field_tid_res =
                            self.lower_type_expr(sc.mod_idx, &sc.ty, &sc.env, &sc.name);
                        self.path_stack.pop();
                        self.current_member_idx = saved_member_idx;
                        let field_tid = field_tid_res?;
                        let (extra_flags, default_or_ioc) = self.member_aux_from_type(field_tid);
                        flags |= extra_flags;

                        local_members.push((
                            MemberEntry {
                                type_id: field_tid,
                                default_or_ioc,
                                tag_canonical,
                                flags,
                                ext_group_idx: NO_EXT_GROUP,
                            },
                            sc.name,
                        ));
                    }
                }
                ExtensionAddition::Group {
                    version,
                    components,
                    ..
                } => {
                    let expanded = expand_component_list(
                        self.symtab,
                        mod_idx,
                        type_name,
                        is_set,
                        components,
                        env,
                    )?;
                    if expanded.is_empty() {
                        continue;
                    }
                    let group_slot = (self.tables.ext_groups.len() + pending_groups.len()) as u16;
                    let local_start = local_members.len();
                    let mut group_opt_def: u16 = 0;

                    for (idx_in_group, sc) in expanded.into_iter().enumerate() {
                        let ext_member_idx = local_members.len();
                        if let Some(EnclosingFrame::Struct { fields }) =
                            self.enclosing_stack.last_mut()
                        {
                            fields.push(EnclosingField {
                                name: sc.name.clone(),
                                member_idx: ext_member_idx,
                                class_field: extract_class_field_name(&sc.ty),
                            });
                        }
                        let tag_canonical = compute_canonical_tag(
                            self.symtab,
                            sc.mod_idx,
                            &sc.ty,
                            &sc.env,
                            if use_auto_tags {
                                let t = next_auto_tag;
                                next_auto_tag += 1;
                                Some(t)
                            } else {
                                None
                            },
                        );
                        let mut flags = MemberFlags::EXT_ADDITION;
                        if idx_in_group == 0 {
                            flags |= MemberFlags::EXT_GROUP_START;
                        }
                        match &sc.modifier {
                            ComponentModifier::Required => {}
                            ComponentModifier::Optional => {
                                flags |= MemberFlags::OPTIONAL;
                                group_opt_def += 1;
                            }
                            ComponentModifier::Default(_) => {
                                flags |= MemberFlags::DEFAULT;
                                group_opt_def += 1;
                            }
                        }
                        if is_implicit_tag(self.symtab, sc.mod_idx, &sc.ty) {
                            flags |= MemberFlags::IMPLICIT_TAG;
                        }

                        let saved_member_idx = self.current_member_idx.replace(ext_member_idx);
                        self.path_stack.push(sc.name.clone());
                        let field_tid_res =
                            self.lower_type_expr(sc.mod_idx, &sc.ty, &sc.env, &sc.name);
                        self.path_stack.pop();
                        self.current_member_idx = saved_member_idx;
                        let field_tid = field_tid_res?;
                        let (extra_flags, default_or_ioc) = self.member_aux_from_type(field_tid);
                        flags |= extra_flags;

                        local_members.push((
                            MemberEntry {
                                type_id: field_tid,
                                default_or_ioc,
                                tag_canonical,
                                flags,
                                ext_group_idx: group_slot,
                            },
                            sc.name,
                        ));
                    }

                    let member_count = (local_members.len() - local_start) as u16;
                    let mut gflags = ExtGroupFlags::NONE;
                    let ver_u16 = match version {
                        Some(lit) => {
                            gflags |= ExtGroupFlags::HAS_VERSION;
                            lit.as_i128()
                                .and_then(|v| u16::try_from(v).ok())
                                .unwrap_or(0)
                        }
                        None => 0,
                    };
                    if group_opt_def == member_count {
                        gflags |= ExtGroupFlags::ALL_OPTIONAL;
                    }
                    pending_groups.push(PendingExtGroup {
                        local_start,
                        member_count,
                        version: ver_u16,
                        preamble_bits: group_opt_def,
                        flags: gflags,
                    });
                }
            }
        }
        self.mono.pop_guard(ext_guard);
        self.enclosing_stack.pop();

        // Apply MemberFlags::UNIQUE to any sibling (root or extension) referenced via `@key`
        // by either root or extension OpenTypes in this struct.
        let key_indices = self.referenced_key_members.pop().unwrap_or_default();
        for key_idx in key_indices {
            if let Some((m, _)) = local_members.get_mut(key_idx) {
                m.flags |= MemberFlags::UNIQUE;
            }
        }

        // Append local_members contiguously to `self.tables.members`!
        let payload_start = self.tables.members.len() as u32;
        let ext_count = local_members.len() - root_count;

        for (mut entry, mname) in local_members {
            // Re-base ext_group_idx in case recursive child lowering added ext_groups while we
            // were collecting local_members!
            if entry.ext_group_idx != NO_EXT_GROUP {
                // Temporarily stored relative to initial ext_groups len — we'll assign final below.
                entry.ext_group_idx = NO_EXT_GROUP;
            }
            self.tables.members.push(entry);
            if self.tables.debug.is_some() {
                let sid = self.intern_str(&mname);
                if let Some(debug) = self.tables.debug.as_mut() {
                    debug.member_names.push(sid);
                }
            }
        }

        // Now emit finalized ExtGroupEntrys and patch their members' `ext_group_idx`.
        for pg in pending_groups {
            let group_id = self.tables.ext_groups.len();
            let group_idx_u16 = u16::try_from(group_id).map_err(|_| {
                SemaError::InternalLimitExceeded {
                    message: "ext_groups table exceeded u16::MAX".to_owned(),
                }
            })?;
            let member_start = payload_start + pg.local_start as u32;
            self.tables.ext_groups.push(ExtGroupEntry {
                member_start,
                member_count: pg.member_count,
                version: pg.version,
                preamble_bits: pg.preamble_bits,
                flags: pg.flags,
                _pad: 0,
            });
            for offset in 0..usize::from(pg.member_count) {
                self.tables.members[member_start as usize + offset].ext_group_idx = group_idx_u16;
            }
        }

        let extensible = lists.extensible || self.symtab.module(mod_idx).extensibility_implied;
        let mut flags = TypeFlags::NONE;
        if extensible {
            flags |= TypeFlags::EXTENSIBLE;
        }
        if !extensible && root_count == 0 {
            flags |= TypeFlags::IS_EMPTY_PDU;
        }

        let preamble_bits = if root_preamble_count >= usize::from(PREAMBLE_BITS_OVERFLOW) {
            PREAMBLE_BITS_OVERFLOW
        } else {
            root_preamble_count as u8
        };

        let ir_kind = if is_set {
            IrTypeKind::Set
        } else {
            IrTypeKind::Sequence
        };

        let simd_hint = if root_preamble_count > 0 {
            SimdOpHint::PreambleScan
        } else {
            SimdOpHint::None
        };

        let mut aper = AperTypeDesc::new_primitive(ir_kind, AperRegime::None);
        aper.payload_start = payload_start;
        aper.payload_count = root_count as u16;
        aper.ext_count = ext_count as u16;
        aper.flags = flags;
        aper.preamble_bits = preamble_bits;
        aper.simd_op_hint = simd_hint.as_u8();
        aper.storage_repr = StorageRepr::InlineScalar.as_u8();

        let mut uper = UperTypeDesc::new_primitive(ir_kind, UperRegime::None);
        uper.payload_start = payload_start;
        uper.payload_count = root_count as u16;
        uper.ext_count = ext_count as u16;
        uper.flags = flags;
        uper.preamble_bits = preamble_bits;
        uper.simd_op_hint = simd_hint.as_u8();
        uper.storage_repr = StorageRepr::InlineScalar.as_u8();

        self.set_slot(slot_tid, aper, uper);
        Ok(())
    }

    fn lower_choice(
        &mut self,
        slot_tid: TypeId,
        mod_idx: ModIdx,
        alts: &AlternativeTypeLists,
        env: &ParamEnv,
        _type_name: &str,
    ) -> Result<(), SemaError> {
        let use_auto_tags = self.symtab.module(mod_idx).tag_default == TagDefault::Automatic
            && !alts.root.iter().any(|a| has_explicit_tag(&a.ty));

        let mut tagged_roots: Vec<(u32, usize, &crate::ast::NamedType)> = alts
            .root
            .iter()
            .enumerate()
            .map(|(idx, nt)| {
                let tag = compute_canonical_tag(
                    self.symtab,
                    mod_idx,
                    &nt.ty,
                    env,
                    if use_auto_tags {
                        Some(idx as u32)
                    } else {
                        None
                    },
                );
                (tag, idx, nt)
            })
            .collect();

        // X.691 §10.2 & §23.2: CHOICE root alternatives are sorted canonically by outermost tag!
        tagged_roots.sort_by_key(|(tag, orig_idx, _)| (*tag, *orig_idx));

        self.enclosing_stack.push(EnclosingFrame::Choice);
        let guard = self.mono.push_guard();

        let mut local_members: Vec<(MemberEntry, String)> = Vec::new();

        for (tag_canonical, _, nt) in tagged_roots {
            let mut flags = MemberFlags::NONE;
            if is_implicit_tag(self.symtab, mod_idx, &nt.ty) {
                flags |= MemberFlags::IMPLICIT_TAG;
            }
            self.path_stack.push(nt.name.clone());
            let alt_tid_res = self.lower_type_expr(mod_idx, &nt.ty, env, &nt.name);
            self.path_stack.pop();
            let alt_tid = alt_tid_res?;
            let (extra_flags, default_or_ioc) = self.member_aux_from_type(alt_tid);
            flags |= extra_flags;

            local_members.push((
                MemberEntry {
                    type_id: alt_tid,
                    default_or_ioc,
                    tag_canonical,
                    flags,
                    ext_group_idx: NO_EXT_GROUP,
                },
                nt.name.clone(),
            ));
        }

        let root_count = local_members.len();
        let mut next_auto_tag = root_count as u32;

        // X.691 §23.8 Note: Version brackets `[[ ... ]]` in CHOICE have NO effect on index
        // assignment or encoding — flatten all extension alternatives sequentially!
        for ext in &alts.extensions {
            let items: &[crate::ast::NamedType] = match ext {
                ExtensionAdditionAlternative::Named(nt) => std::slice::from_ref(nt),
                ExtensionAdditionAlternative::Group { alternatives, .. } => alternatives.as_slice(),
            };
            for nt in items {
                let tag_canonical = compute_canonical_tag(
                    self.symtab,
                    mod_idx,
                    &nt.ty,
                    env,
                    if use_auto_tags {
                        let t = next_auto_tag;
                        next_auto_tag += 1;
                        Some(t)
                    } else {
                        None
                    },
                );
                let mut flags = MemberFlags::EXT_ADDITION;
                if is_implicit_tag(self.symtab, mod_idx, &nt.ty) {
                    flags |= MemberFlags::IMPLICIT_TAG;
                }
                self.path_stack.push(nt.name.clone());
                let alt_tid_res = self.lower_type_expr(mod_idx, &nt.ty, env, &nt.name);
                self.path_stack.pop();
                let alt_tid = alt_tid_res?;
                let (extra_flags, default_or_ioc) = self.member_aux_from_type(alt_tid);
                flags |= extra_flags;

                local_members.push((
                    MemberEntry {
                        type_id: alt_tid,
                        default_or_ioc,
                        tag_canonical,
                        flags,
                        ext_group_idx: NO_EXT_GROUP,
                    },
                    nt.name.clone(),
                ));
            }
        }

        self.mono.pop_guard(guard);
        self.enclosing_stack.pop();

        let payload_start = self.tables.members.len() as u32;
        let ext_count = local_members.len() - root_count;
        for (entry, mname) in local_members {
            self.tables.members.push(entry);
            if self.tables.debug.is_some() {
                let sid = self.intern_str(&mname);
                if let Some(debug) = self.tables.debug.as_mut() {
                    debug.member_names.push(sid);
                }
            }
        }

        let extensible = alts.extensible || self.symtab.module(mod_idx).extensibility_implied;
        let ext_flag = if extensible {
            TypeFlags::EXTENSIBLE
        } else {
            TypeFlags::NONE
        };

        let mut aper = AperTypeDesc::new_primitive(IrTypeKind::Choice, AperRegime::ZeroBits);
        aper.payload_start = payload_start;
        aper.payload_count = root_count as u16;
        aper.ext_count = ext_count as u16;
        aper.range_or_ub = root_count as u32;
        aper.storage_repr = StorageRepr::InlineScalar.as_u8();

        let mut uper = UperTypeDesc::new_primitive(IrTypeKind::Choice, UperRegime::ZeroBits);
        uper.payload_start = payload_start;
        uper.payload_count = root_count as u16;
        uper.ext_count = ext_count as u16;
        uper.range_or_ub = root_count as u32;
        uper.storage_repr = StorageRepr::InlineScalar.as_u8();

        match root_count {
            0 | 1 => {
                aper.aper_regime = AperRegime::ZeroBits.as_u8();
                aper.flags = ext_flag;
                uper.uper_regime = UperRegime::ZeroBits.as_u8();
                uper.flags = ext_flag;
            }
            n @ 2..=255 => {
                let bw = ceil_log2_u128(n as u128);
                aper.aper_regime = AperRegime::ConstrainedBitField.as_u8();
                aper.bit_width = bw;
                aper.flags = ext_flag;
                uper.uper_regime = UperRegime::ConstrainedBitField.as_u8();
                uper.bit_width = bw;
                uper.flags = ext_flag;
            }
            256 => {
                aper.aper_regime = AperRegime::OneOctetAligned.as_u8();
                aper.bit_width = 8;
                aper.flags = ext_flag | TypeFlags::ALIGN_BEFORE;
                uper.uper_regime = UperRegime::ConstrainedBitField.as_u8();
                uper.bit_width = 8;
                uper.flags = ext_flag;
            }
            n => {
                let bw = ceil_log2_u128(n as u128);
                aper.aper_regime = AperRegime::TwoOctetAligned.as_u8();
                aper.bit_width = 16;
                aper.flags = ext_flag | TypeFlags::ALIGN_BEFORE;
                uper.uper_regime = UperRegime::ConstrainedBitField.as_u8();
                uper.bit_width = bw;
                uper.flags = ext_flag;
            }
        }

        self.set_slot(slot_tid, aper, uper);
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn lower_sequence_of(
        &mut self,
        slot_tid: TypeId,
        mod_idx: ModIdx,
        sof: &SequenceOfType,
        env: &ParamEnv,
        outer_constraints: &[(ModIdx, Constraint, ParamEnv)],
        is_set_of: bool,
        type_name: &str,
    ) -> Result<(), SemaError> {
        let mut size_chain: Vec<(ModIdx, &Constraint, &ParamEnv)> = Vec::new();
        if let Some(c) = &sof.constraint {
            size_chain.push((mod_idx, c.as_ref(), env));
        }
        for (m, c, e) in outer_constraints {
            size_chain.push((*m, c, e));
        }
        let eff = compute_effective_size_constraint(self.symtab, &size_chain, type_name)?;

        // X.682 §10.10: SEQUENCE OF / SET OF counts as 1 enclosing construction level!
        // Also guards recursive cycles (allows size 0 or bounded recursion).
        self.enclosing_stack.push(EnclosingFrame::SequenceOf);
        let guard = self.mono.push_guard();
        let elem_label = sof
            .element_name
            .clone()
            .unwrap_or_else(|| "item".to_owned());
        self.path_stack.push(elem_label.clone());
        let elem_tid_res = self.lower_type_expr(mod_idx, &sof.element, env, &elem_label);
        self.path_stack.pop();
        self.mono.pop_guard(guard);
        self.enclosing_stack.pop();
        let elem_tid = elem_tid_res?;

        let lb_i64 = eff.lb.unwrap_or(0).min(i64::MAX as u128) as i64;
        let ub_u32 = eff
            .ub
            .and_then(|u| u32::try_from(u).ok())
            .unwrap_or(u32::MAX);
        let is_fixed = eff.has_size && eff.lb == eff.ub && eff.ub.is_some_and(|u| u < 65_536);

        let mut base_flags = TypeFlags::NONE;
        if eff.extensible {
            base_flags |= TypeFlags::EXTENSIBLE;
        }
        if eff.has_size {
            base_flags |= TypeFlags::HAS_SIZE_CONSTRAINT;
        }

        // Apply CompilerConfig storage policy (AGENTS.md §4.1):
        // Priority 1: explicit per-path override (`path_caps`) >
        // Priority 2: global `StoragePolicy::StaticCap(max_inline_ub)` auto-staticization threshold.
        let (storage_repr, static_cap) = if let Some(cap) = self.current_path_cap() {
            (StorageRepr::StaticCapVec, cap)
        } else {
            match self.config.default_storage {
                StoragePolicy::Pool => (StorageRepr::PooledSlice, 0),
                StoragePolicy::StaticCap(max_inline_ub) => {
                    if max_inline_ub > 0
                        && !eff.extensible
                        && eff.has_size
                        && ub_u32 >= 1
                        && ub_u32 <= u32::from(max_inline_ub)
                    {
                        (StorageRepr::StaticCapVec, ub_u32 as u16)
                    } else {
                        (StorageRepr::PooledSlice, 0)
                    }
                }
            }
        };

        let ir_kind = if is_set_of {
            IrTypeKind::SetOf
        } else {
            IrTypeKind::SequenceOf
        };

        let mut aper = AperTypeDesc::new_primitive(ir_kind, AperRegime::VariableUnconstrained);
        aper.lb_or_aux = lb_i64;
        aper.range_or_ub = ub_u32;
        aper.payload_start = elem_tid.as_u32();
        aper.storage_repr = storage_repr.as_u8();
        aper.static_cap = static_cap;

        let mut uper = UperTypeDesc::new_primitive(ir_kind, UperRegime::VariableUnconstrained);
        uper.lb_or_aux = lb_i64;
        uper.range_or_ub = ub_u32;
        uper.payload_start = elem_tid.as_u32();
        uper.storage_repr = storage_repr.as_u8();
        uper.static_cap = static_cap;

        // APER SEQUENCE OF regimes (X.691 §20):
        if is_fixed {
            let ub = eff.ub.unwrap();
            if ub == 0 && !eff.extensible {
                aper.aper_regime = AperRegime::ZeroBits.as_u8();
                aper.flags = base_flags | TypeFlags::IS_EMPTY_PDU;
            } else {
                aper.aper_regime = AperRegime::FixedUnaligned.as_u8();
                aper.flags = base_flags;
            }
        } else if eff.has_size && eff.ub.is_some_and(|u| u < 65_536) {
            let lb = eff.lb.unwrap_or(0);
            let ub = eff.ub.unwrap();
            let len_range = ub - lb + 1;
            aper.aper_regime = AperRegime::VariableConstrained.as_u8();
            aper.flags = base_flags
                | if len_range >= 256 {
                    TypeFlags::ALIGN_BEFORE
                } else {
                    TypeFlags::NONE
                };
        } else {
            aper.aper_regime = AperRegime::VariableUnconstrained.as_u8();
            aper.flags = base_flags | TypeFlags::ALIGN_BEFORE;
        }

        // UPER SEQUENCE OF regimes (X.691 §20):
        if is_fixed {
            let ub = eff.ub.unwrap();
            if ub == 0 && !eff.extensible {
                uper.uper_regime = UperRegime::ZeroBits.as_u8();
                uper.flags = base_flags | TypeFlags::IS_EMPTY_PDU;
            } else {
                uper.uper_regime = UperRegime::FixedSize.as_u8();
                uper.flags = base_flags;
            }
        } else if eff.has_size && eff.ub.is_some_and(|u| u < 65_536) {
            uper.uper_regime = UperRegime::VariableConstrained.as_u8();
            uper.flags = base_flags;
        } else {
            uper.uper_regime = UperRegime::VariableUnconstrained.as_u8();
            uper.flags = base_flags;
        }

        self.set_slot(slot_tid, aper, uper);
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn lower_object_class_field(
        &mut self,
        slot_tid: TypeId,
        mod_idx: ModIdx,
        target: &crate::ast::DefinedRef,
        field_path: &[String],
        env: &ParamEnv,
        constraints: &[(ModIdx, Constraint, ParamEnv)],
        type_name: &str,
    ) -> Result<(), SemaError> {
        let class_key = self.resolve_class_ref(mod_idx, target, env, type_name)?;
        let class = self
            .ioc_reg
            .get_or_compile_class(self.symtab, class_key)?
            .clone();

        let Some(first_field) = field_path.first() else {
            return Err(SemaError::InvalidConstraint {
                module: self.symtab.module(mod_idx).name.clone(),
                context: type_name.to_owned(),
                message: "empty field path in ObjectClassFieldType".to_owned(),
            });
        };
        let Some(&field_idx) = class.field_by_name.get(first_field) else {
            return Err(SemaError::UnresolvedSymbol {
                module: self.symtab.module(mod_idx).name.clone(),
                symbol: format!("{}.{first_field}", class.name),
                context: type_name.to_owned(),
            });
        };

        let field = &class.fields[field_idx];

        // Case 1: Fixed-type value or value-set field -> lowers to concrete governing Type!
        // (X.681 §14.3, X.691 §10.3.4–§10.3.5: table constraints do NOT alter PER bit-width!)
        match &field.kind {
            CompiledFieldKind::FixedTypeValue { governor, .. }
            | CompiledFieldKind::FixedTypeValueSet { governor, .. } => {
                let gov_mod = class.mod_idx.unwrap_or(mod_idx);
                let empty_env = ParamEnv::new();
                // Still validate any ComponentRelationConstraint `@` notation on fixed-type fields
                // (e.g. `criticality S1AP-PROTOCOL-IES.&criticality ({IEsSetParam}{@id})`).
                let refs: Vec<_> = constraints.iter().map(|(m, c, e)| (*m, c, e)).collect();
                if let Some((_cm, _os, at_list, _ce)) = find_component_relation(&refs) {
                    let mod_name = self.symtab.module(mod_idx).name.clone();
                    for at in at_list {
                        let resolved_at =
                            resolve_at_notation(&self.enclosing_stack, at, &mod_name, type_name)?;
                        if let Some(sib_idx) = resolved_at.sibling_member_idx {
                            if let Some(keys) = self.referenced_key_members.last_mut() {
                                keys.insert(sib_idx);
                            }
                        }
                    }
                }
                return self.lower_type_into_slot(
                    slot_tid,
                    gov_mod,
                    governor,
                    &empty_env,
                    &[],
                    type_name,
                );
            }
            _ => {}
        }

        // Case 2: Type field or variable-type field -> OPEN TYPE (X.681 §14.2, §14.4)!
        let refs: Vec<_> = constraints.iter().map(|(m, c, e)| (*m, c, e)).collect();
        let mut ioc_set_id_opt = None;
        let mut simd_hint = SimdOpHint::None;

        if let Some((c_mod, obj_set, at_list, c_env)) = find_component_relation(&refs) {
            let mod_name = self.symtab.module(c_mod).name.clone();
            let resolved_at = if let Some(first_at) = at_list.first() {
                Some(resolve_at_notation(
                    &self.enclosing_stack,
                    first_at,
                    &mod_name,
                    type_name,
                )?)
            } else {
                None
            };

            let key_member_offset: i16 = match (&resolved_at, self.current_member_idx) {
                (
                    Some(at_target),
                    Some(self_idx),
                ) => {
                    if let Some(sib_idx) = at_target.sibling_member_idx {
                        if let Some(keys) = self.referenced_key_members.last_mut() {
                            keys.insert(sib_idx);
                        }
                        (sib_idx as i16) - (self_idx as i16)
                    } else {
                        // Outer-level @..key reference (e.g., MiniAuditWrapper `@..procedureCode`).
                        0
                    }
                }
                _ => 0,
            };

            let key_field_name = resolved_at
                .as_ref()
                .and_then(|r| r.class_field.clone())
                .or_else(|| class.unique_field.map(|idx| class.fields[idx].name.clone()))
                .unwrap_or_else(|| "&id".to_owned());

            let resolved_os = self.ioc_reg.eval_object_set_spec(
                self.symtab,
                c_mod,
                c_env,
                class_key,
                &obj_set.spec,
                type_name,
            )?;

            let emit_key = EmittedIocKey {
                object_set_key: resolved_os.canonical_key.clone(),
                key_field: key_field_name.clone(),
                value_field: first_field.clone(),
                key_member_offset,
            };

            let set_id = if let Some(existing) = self.ioc_reg.find_emitted(&emit_key) {
                existing
            } else {
                let mut rows = Vec::with_capacity(resolved_os.objects.len());
                let guard = self.mono.push_guard();
                let saved_enclosing = std::mem::take(&mut self.enclosing_stack);
                let saved_member_idx = self.current_member_idx.take();

                let mut decl_rank = 0u16;
                for obj in &resolved_os.objects {
                    let Some(target_setting) = obj.fields.get(first_field.as_str()) else {
                        // Optional type field omitted on this object (e.g., Class-2 procedure
                        // omitting &SuccessfulOutcome / &UnsuccessfulOutcome).
                        continue;
                    };
                    let FieldSetting::Type(target_ty) = &target_setting.setting else {
                        continue;
                    };
                    let Some(key_i128) = eval_obj_int_field(self.symtab, obj, &key_field_name) else {
                        continue;
                    };
                    let Ok(key_i64) = i64::try_from(key_i128) else {
                        continue;
                    };

                    let target_tid = self.lower_type_expr(
                        target_setting.mod_idx,
                        target_ty,
                        &target_setting.env,
                        &resolved_os.canonical_name,
                    )?;
                    let criticality =
                        extract_object_criticality(self.symtab, &class, obj, first_field);
                    let presence = extract_object_presence(&class, obj);
                    let key_name = extract_object_key_name(obj, &key_field_name);
                    let rank = decl_rank;
                    decl_rank = decl_rank.saturating_add(1);

                    rows.push(IocDispatchRow {
                        key: key_i64,
                        target_type: target_tid,
                        criticality,
                        presence,
                        decl_rank: rank,
                        key_name,
                    });
                }

                self.enclosing_stack = saved_enclosing;
                self.current_member_idx = saved_member_idx;
                self.mono.pop_guard(guard);

                let debug_set_name = if first_field == "&Value" || first_field == "&Extension" {
                    resolved_os.canonical_name.clone()
                } else {
                    format!("{}.{}", resolved_os.canonical_name, first_field)
                };

                self.ioc_reg.emit_ioc_table(
                    emit_key,
                    &debug_set_name,
                    resolved_os.extensible,
                    rows,
                    &mut self.tables.ioc,
                    self.tables.debug.as_mut(),
                    &mut self.stats.ioc_kinds,
                )?
            };

            if self
                .tables
                .ioc
                .sets
                .get(set_id.index())
                .and_then(|s| s.dispatch_kind())
                == Some(vasn_ir::IocDispatchKind::SimdSoaU16)
            {
                simd_hint = SimdOpHint::SimdIocU16;
            }
            ioc_set_id_opt = Some(set_id);
        }

        let payload_start = ioc_set_id_opt.map_or(NO_PAYLOAD, |id| id.as_u32());

        let mut aper = AperTypeDesc::new_primitive(IrTypeKind::OpenType, AperRegime::None);
        aper.payload_start = payload_start;
        aper.flags = TypeFlags::ALIGN_BEFORE | TypeFlags::ALIGN_PAYLOAD;
        aper.simd_op_hint = simd_hint.as_u8();
        aper.storage_repr = StorageRepr::BorrowedSlice.as_u8();

        let mut uper = UperTypeDesc::new_primitive(IrTypeKind::OpenType, UperRegime::None);
        uper.payload_start = payload_start;
        uper.simd_op_hint = simd_hint.as_u8();
        uper.storage_repr = StorageRepr::BorrowedSlice.as_u8();

        self.set_slot(slot_tid, aper, uper);
        Ok(())
    }

    fn resolve_class_ref(
        &self,
        mod_idx: ModIdx,
        target: &crate::ast::DefinedRef,
        env: &ParamEnv,
        context: &str,
    ) -> Result<ClassKey, SemaError> {
        if target.module.is_none() {
            if let Some(ResolvedParam::Class(ck)) = env.get(&target.name) {
                return Ok(*ck);
            }
        }
        match self.symtab.resolve(mod_idx, target, context)? {
            ResolvedSymbol::BuiltinClass(bc) => Ok(ClassKey::Builtin(bc)),
            ResolvedSymbol::Assignment(loc) => self.ioc_reg.resolve_class_key(self.symtab, loc),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn lower_selection(
        &mut self,
        slot_tid: TypeId,
        mut mod_idx: ModIdx,
        identifier: &str,
        choice_type: &Type,
        env: &ParamEnv,
        extra_constraints: &[(ModIdx, Constraint, ParamEnv)],
        type_name: &str,
    ) -> Result<(), SemaError> {
        let mut cur_ty = choice_type.clone();
        let mut cur_env = env.clone();
        for _ in 0..32 {
            match &cur_ty.kind {
                TypeKind::Tagged { inner, .. } | TypeKind::EncodingPrefixed { inner, .. } => {
                    cur_ty = (**inner).clone();
                }
                TypeKind::Defined {
                    target,
                    params: None,
                } => {
                    if let ResolvedSymbol::Assignment(loc) =
                        self.symtab.resolve(mod_idx, target, type_name)?
                    {
                        if let Assignment::Type(ta) = self.symtab.assignment(loc) {
                            mod_idx = loc.mod_idx;
                            cur_ty = ta.ty.clone();
                            cur_env = ParamEnv::new();
                            continue;
                        }
                    }
                    break;
                }
                TypeKind::Choice(alts) => {
                    for nt in &alts.root {
                        if nt.name == identifier {
                            return self.lower_type_into_slot(
                                slot_tid,
                                mod_idx,
                                &nt.ty,
                                &cur_env,
                                extra_constraints,
                                type_name,
                            );
                        }
                    }
                    for ext in &alts.extensions {
                        let items: &[crate::ast::NamedType] = match ext {
                            ExtensionAdditionAlternative::Named(nt) => std::slice::from_ref(nt),
                            ExtensionAdditionAlternative::Group { alternatives, .. } => {
                                alternatives.as_slice()
                            }
                        };
                        for nt in items {
                            if nt.name == identifier {
                                return self.lower_type_into_slot(
                                    slot_tid,
                                    mod_idx,
                                    &nt.ty,
                                    &cur_env,
                                    extra_constraints,
                                    type_name,
                                );
                            }
                        }
                    }
                    return Err(SemaError::UnresolvedSymbol {
                        module: self.symtab.module(mod_idx).name.clone(),
                        symbol: identifier.to_owned(),
                        context: format!("CHOICE selection in {type_name}"),
                    });
                }
                _ => break,
            }
        }
        Err(SemaError::InvalidConstraint {
            module: self.symtab.module(mod_idx).name.clone(),
            context: type_name.to_owned(),
            message: format!("selection target for '{identifier}' is not a CHOICE type"),
        })
    }

    /// Lowers `INSTANCE OF Class` to its associated 2-field `SEQUENCE { type-id OID, value OPEN TYPE }`
    /// per X.681 Annex C.6.
    fn lower_instance_of(&mut self, slot_tid: TypeId) -> Result<(), SemaError> {
        let oid_tid = self.alloc_type_slot("INSTANCE-OF.type-id", "<builtin>");
        self.lower_unconstrained_blob(oid_tid, IrTypeKind::ObjectIdentifier);

        let open_tid = self.alloc_type_slot("INSTANCE-OF.value", "<builtin>");
        let mut o_aper = AperTypeDesc::new_primitive(IrTypeKind::OpenType, AperRegime::None);
        o_aper.flags = TypeFlags::ALIGN_BEFORE | TypeFlags::ALIGN_PAYLOAD;
        o_aper.storage_repr = StorageRepr::BorrowedSlice.as_u8();
        let mut o_uper = UperTypeDesc::new_primitive(IrTypeKind::OpenType, UperRegime::None);
        o_uper.storage_repr = StorageRepr::BorrowedSlice.as_u8();
        self.set_slot(open_tid, o_aper, o_uper);

        let start = self.tables.members.len() as u32;
        self.tables.members.push(MemberEntry {
            type_id: oid_tid,
            default_or_ioc: NO_DEFAULT_OR_IOC,
            tag_canonical: vasn_ir::pack_canonical_tag(vasn_ir::TagClass::UNIVERSAL, 6),
            flags: MemberFlags::UNIQUE,
            ext_group_idx: NO_EXT_GROUP,
        });
        self.tables.members.push(MemberEntry {
            type_id: open_tid,
            default_or_ioc: NO_DEFAULT_OR_IOC,
            tag_canonical: vasn_ir::pack_canonical_tag(vasn_ir::TagClass::CONTEXT, 0),
            flags: MemberFlags::OPEN_TYPE,
            ext_group_idx: NO_EXT_GROUP,
        });
        if self.tables.debug.is_some() {
            let s0 = self.intern_str("type-id");
            let s1 = self.intern_str("value");
            if let Some(debug) = self.tables.debug.as_mut() {
                debug.member_names.push(s0);
                debug.member_names.push(s1);
            }
        }

        let mut aper = AperTypeDesc::new_primitive(IrTypeKind::Sequence, AperRegime::None);
        aper.payload_start = start;
        aper.payload_count = 2;
        let mut uper = UperTypeDesc::new_primitive(IrTypeKind::Sequence, UperRegime::None);
        uper.payload_start = start;
        uper.payload_count = 2;
        self.set_slot(slot_tid, aper, uper);
        Ok(())
    }

    /// Inspects a lowered field type descriptor to populate `MemberFlags::OPEN_TYPE` /
    /// `MemberFlags::CONTAINING` and `MemberEntry::default_or_ioc`.
    fn member_aux_from_type(&self, field_tid: TypeId) -> (u16, u32) {
        let desc = self.tables.aper_types[field_tid.index()];
        match desc.type_kind() {
            Some(IrTypeKind::OpenType) => (
                MemberFlags::OPEN_TYPE,
                if desc.payload_start != NO_PAYLOAD {
                    desc.payload_start
                } else {
                    NO_DEFAULT_OR_IOC
                },
            ),
            Some(IrTypeKind::BitString | IrTypeKind::OctetString)
                if desc.payload_start != NO_PAYLOAD =>
            {
                (MemberFlags::CONTAINING, desc.payload_start)
            }
            _ => (MemberFlags::NONE, NO_DEFAULT_OR_IOC),
        }
    }

    /// Post-lowering pass resolving forward-reference-dependent metadata:
    /// 1. `Alias` storage/width propagation;
    /// 2. `SequenceOf`/`SetOf` `BatchConstrainedInt` SIMD hint;
    /// 3. `Sequence`/`Set` `FixedBitWindow` SIMD hint & `fixed_bit_width`.
    fn post_pass_refine(&mut self) {
        let count = self.tables.aper_types.len();

        // 1. Propagate storage_repr, static_cap, fixed_bit_width across Alias chains.
        for idx in 0..count {
            if self.tables.aper_types[idx].type_kind() == Some(IrTypeKind::Alias) {
                let target = self.resolve_alias_target(TypeId::new(idx as u32));
                let ta = self.tables.aper_types[target.index()];
                let tu = self.tables.uper_types[target.index()];
                self.tables.aper_types[idx].storage_repr = ta.storage_repr;
                self.tables.aper_types[idx].static_cap = ta.static_cap;
                self.tables.aper_types[idx].fixed_bit_width = ta.fixed_bit_width;
                self.tables.uper_types[idx].storage_repr = tu.storage_repr;
                self.tables.uper_types[idx].static_cap = tu.static_cap;
                self.tables.uper_types[idx].fixed_bit_width = tu.fixed_bit_width;
            }
        }

        // 1.5. Backfill MemberFlags::OPEN_TYPE / MemberFlags::CONTAINING and default_or_ioc for
        //      members whose target type was pre-allocated and lowered later in source order
        //      (e.g. NR-RRC forward-referenced CONTAINING OCTET/BIT STRING definitions).
        for idx in 0..self.tables.members.len() {
            let target_tid = self.resolve_alias_target(self.tables.members[idx].type_id);
            let (extra_flags, aux) = self.member_aux_from_type(target_tid);
            if extra_flags != MemberFlags::NONE {
                self.tables.members[idx].flags |= extra_flags;
                if self.tables.members[idx].default_or_ioc == NO_DEFAULT_OR_IOC
                    && aux != NO_DEFAULT_OR_IOC
                {
                    self.tables.members[idx].default_or_ioc = aux;
                }
            }
        }

        // 2. Refine SequenceOf / SetOf -> BatchConstrainedInt SIMD hint.
        for idx in 0..count {
            let kind = self.tables.aper_types[idx].type_kind();
            if matches!(kind, Some(IrTypeKind::SequenceOf | IrTypeKind::SetOf)) {
                let elem_tid = self.resolve_alias_target(TypeId::new(
                    self.tables.aper_types[idx].payload_start,
                ));
                let ea = self.tables.aper_types[elem_tid.index()];
                let eu = self.tables.uper_types[elem_tid.index()];
                if eu.type_kind() == Some(IrTypeKind::Integer)
                    && !eu.is_extensible()
                    && eu.regime() == Some(UperRegime::ConstrainedBitField)
                    && (1..=16).contains(&eu.bit_width)
                {
                    self.tables.uper_types[idx].simd_op_hint =
                        SimdOpHint::BatchConstrainedInt.as_u8();
                }
                if ea.type_kind() == Some(IrTypeKind::Integer)
                    && !ea.is_extensible()
                    && matches!(
                        ea.regime(),
                        Some(
                            AperRegime::ConstrainedBitField
                                | AperRegime::OneOctetAligned
                                | AperRegime::TwoOctetAligned
                        )
                    )
                    && (1..=16).contains(&ea.bit_width)
                {
                    self.tables.aper_types[idx].simd_op_hint =
                        SimdOpHint::BatchConstrainedInt.as_u8();
                }
            }
        }

        // 3. Refine non-extensible, no-optional SEQUENCE / SET with all fixed-width unaligned
        //    root fields -> FixedBitWindow SIMD hint & total fixed_bit_width!
        for idx in 0..count {
            let aper = self.tables.aper_types[idx];
            if !matches!(aper.type_kind(), Some(IrTypeKind::Sequence | IrTypeKind::Set)) {
                continue;
            }
            if aper.is_extensible() || aper.preamble_bits > 0 || aper.payload_count < 2 {
                continue;
            }
            let start = aper.payload_start as usize;
            let end = start + usize::from(aper.payload_count);
            let Some(members) = self.tables.members.get(start..end) else {
                continue;
            };

            let mut aper_sum: u32 = 0;
            let mut aper_ok = true;
            let mut uper_sum: u32 = 0;
            let mut uper_ok = true;

            for m in members {
                let target = self.resolve_alias_target(m.type_id);
                let ma = self.tables.aper_types[target.index()];
                let mu = self.tables.uper_types[target.index()];

                if ma.fixed_bit_width == 0
                    || TypeFlags::has(ma.flags, TypeFlags::ALIGN_BEFORE)
                    || TypeFlags::has(ma.flags, TypeFlags::ALIGN_PAYLOAD)
                {
                    aper_ok = false;
                } else {
                    aper_sum += u32::from(ma.fixed_bit_width);
                }

                if mu.fixed_bit_width == 0 {
                    uper_ok = false;
                } else {
                    uper_sum += u32::from(mu.fixed_bit_width);
                }
            }

            if aper_ok && (2..=128).contains(&aper_sum) {
                self.tables.aper_types[idx].fixed_bit_width = aper_sum as u16;
                self.tables.aper_types[idx].simd_op_hint = SimdOpHint::FixedBitWindow.as_u8();
            }
            if uper_ok && (2..=128).contains(&uper_sum) {
                self.tables.uper_types[idx].fixed_bit_width = uper_sum as u16;
                self.tables.uper_types[idx].simd_op_hint = SimdOpHint::FixedBitWindow.as_u8();
            }
        }
    }

    fn resolve_alias_target(&self, mut tid: TypeId) -> TypeId {
        for _ in 0..16 {
            if !tid.is_valid() || tid.index() >= self.tables.aper_types.len() {
                break;
            }
            let desc = self.tables.aper_types[tid.index()];
            if desc.type_kind() == Some(IrTypeKind::Alias) {
                let next = TypeId::new(desc.payload_start);
                if next == tid {
                    break;
                }
                tid = next;
            } else {
                break;
            }
        }
        tid
    }
}

#[inline]
fn ceil_log2_u128(n: u128) -> u8 {
    if n <= 1 {
        0
    } else {
        (128 - (n - 1).leading_zeros()) as u8
    }
}

fn extract_class_field_name(ty: &Type) -> Option<String> {
    match &ty.kind {
        TypeKind::ObjectClassField { field_path, .. } => field_path.first().cloned(),
        TypeKind::Tagged { inner, .. } | TypeKind::EncodingPrefixed { inner, .. } => {
            extract_class_field_name(inner)
        }
        _ => None,
    }
}

fn is_implicit_tag(symtab: &SymbolTable<'_>, mod_idx: ModIdx, ty: &Type) -> bool {
    match &ty.kind {
        TypeKind::Tagged { mode, .. } => match mode {
            Some(TagMode::Implicit) => true,
            Some(TagMode::Explicit) => false,
            None => symtab.module(mod_idx).tag_default == TagDefault::Implicit,
        },
        _ => symtab.module(mod_idx).tag_default == TagDefault::Automatic,
    }
}
