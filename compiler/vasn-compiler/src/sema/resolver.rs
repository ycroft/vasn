//! Multi-module ASN.1 symbol table, `EXPORTS`/`IMPORTS` validation, constant evaluation,
//! `ENUMERATED` canonical numbering, and `COMPONENTS OF` expansion.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use crate::ast::{
    Assignment, ComponentType, DefinedRef, EnumeratedType, Exports, IntLiteral, ModuleDef,
    NamedNumber, NamedNumberValue, Type, TypeKind, Value, ValueKind, ValueOrRawObject,
};
use crate::sema::error::SemaError;
use crate::sema::monomorph::ParamEnv;

/// Index of a module within `&[ModuleDef]`.
pub type ModIdx = usize;

/// Location of a resolved top-level assignment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SymbolLoc {
    /// Defining module index.
    pub mod_idx: ModIdx,
    /// Assignment index inside `modules[mod_idx].assignments`.
    pub assign_idx: usize,
}

/// Built-in X.681 useful Information Object Classes (Annex A & B).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BuiltinClass {
    /// `TYPE-IDENTIFIER` (X.681 Annex A).
    TypeIdentifier,
    /// `ABSTRACT-SYNTAX` (X.681 Annex B).
    AbstractSyntax,
}

/// Outcome of resolving a symbol reference.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ResolvedSymbol {
    /// User-defined top-level assignment in one of the compiled modules.
    Assignment(SymbolLoc),
    /// Built-in X.681 useful class (`TYPE-IDENTIFIER` or `ABSTRACT-SYNTAX`).
    BuiltinClass(BuiltinClass),
}

/// Cross-module symbol table constructed from `&[ModuleDef]`.
pub struct SymbolTable<'a> {
    /// Input modules slice.
    pub modules: &'a [ModuleDef],
    /// Module name -> `ModIdx`.
    module_by_name: HashMap<&'a str, ModIdx>,
    /// Per-module local assignments: `symbol_name -> assign_idx`.
    locals: Vec<HashMap<&'a str, usize>>,
    /// Per-module exported symbol set (`None` = `Exports::All`, `Some(set)` = explicit list).
    exports: Vec<Option<HashSet<&'a str>>>,
    /// Per-module resolved imports: `symbol_name -> SymbolLoc`.
    imports: Vec<HashMap<&'a str, SymbolLoc>>,
    /// Per-module unresolved imports from an *existing* module (e.g., Wireshark's commented-out
    /// `SetupRelease` in NR-RRC). Always errors if actually referenced or if `strict_unused_imports`.
    missing_imports: Vec<HashMap<&'a str, &'a str>>,
    /// Symbols exported by *precisely one* loaded module (`None` if exported by >=2 modules).
    unique_exported: HashMap<&'a str, Option<SymbolLoc>>,
    /// Whether unique exported fallback without explicit `IMPORTS` is enabled.
    implicit_cross_module_fallback: bool,
    /// Non-fatal warnings recorded during symbol resolution (including any implicit fallbacks).
    pub warnings: RefCell<Vec<String>>,
    /// Deduplication set for implicit fallback warnings.
    implicit_warned: RefCell<BTreeSet<(ModIdx, SymbolLoc)>>,
}

impl<'a> SymbolTable<'a> {
    /// Builds and validates the cross-module symbol table for `modules`.
    pub fn build(
        modules: &'a [ModuleDef],
        strict_unused_imports: bool,
        implicit_cross_module_fallback: bool,
    ) -> Result<Self, SemaError> {
        let mut module_by_name = HashMap::with_capacity(modules.len());
        let mut locals = Vec::with_capacity(modules.len());
        let mut exports = Vec::with_capacity(modules.len());

        // Pass 1: Register modules, local assignments, and EXPORTS tables.
        for (mod_idx, module) in modules.iter().enumerate() {
            if module_by_name.insert(module.name.as_str(), mod_idx).is_some() {
                return Err(SemaError::DuplicateModule {
                    module: module.name.clone(),
                });
            }

            let mut local_map = HashMap::with_capacity(module.assignments.len());
            for (assign_idx, assign) in module.assignments.iter().enumerate() {
                let name = assignment_name(assign);
                if local_map.insert(name, assign_idx).is_some() {
                    return Err(SemaError::DuplicateSymbol {
                        module: module.name.clone(),
                        symbol: name.to_owned(),
                    });
                }
            }
            locals.push(local_map);

            let exp = match &module.exports {
                Exports::All => None,
                Exports::Symbols(list) => {
                    let mut set = HashSet::with_capacity(list.len());
                    for sym in list {
                        set.insert(sym.name.as_str());
                    }
                    Some(set)
                }
            };
            exports.push(exp);
        }

        // Pass 2: Validate and bind IMPORTS clauses across modules.
        let mut imports = Vec::with_capacity(modules.len());
        let mut missing_imports = Vec::with_capacity(modules.len());
        let mut warnings = Vec::new();

        for module in modules {
            let mut imp_map = HashMap::new();
            let mut missing_map = HashMap::new();

            for imp_group in &module.imports {
                let Some(&src_mod_idx) = module_by_name.get(imp_group.module.as_str()) else {
                    let first_sym = imp_group
                        .symbols
                        .first()
                        .map_or("<none>", |s| s.name.as_str());
                    return Err(SemaError::UnresolvedImport {
                        importing_module: module.name.clone(),
                        from_module: imp_group.module.clone(),
                        symbol: first_sym.to_owned(),
                        reason: format!("source module '{}' not found", imp_group.module),
                    });
                };

                for sym in &imp_group.symbols {
                    let sym_name = sym.name.as_str();
                    if let Some(&assign_idx) = locals[src_mod_idx].get(sym_name) {
                        // Enforce EXPORTS visibility (X.680 §13.13–§13.14).
                        if let Some(exp_set) = &exports[src_mod_idx] {
                            if !exp_set.contains(sym_name) {
                                return Err(SemaError::UnresolvedImport {
                                    importing_module: module.name.clone(),
                                    from_module: imp_group.module.clone(),
                                    symbol: sym.name.clone(),
                                    reason: format!(
                                        "symbol '{}' is not exported by module '{}'",
                                        sym.name, imp_group.module
                                    ),
                                });
                            }
                        }
                        imp_map.insert(
                            sym_name,
                            SymbolLoc {
                                mod_idx: src_mod_idx,
                                assign_idx,
                            },
                        );
                    } else if strict_unused_imports {
                        return Err(SemaError::UnresolvedImport {
                            importing_module: module.name.clone(),
                            from_module: imp_group.module.clone(),
                            symbol: sym.name.clone(),
                            reason: format!(
                                "symbol '{}' is not defined in module '{}'",
                                sym.name, imp_group.module
                            ),
                        });
                    } else {
                        missing_map.insert(sym_name, imp_group.module.as_str());
                        warnings.push(format!(
                            "module '{}' imports '{}' from '{}', which does not define it (tolerated only if unused)",
                            module.name, sym.name, imp_group.module
                        ));
                    }
                }
            }

            imports.push(imp_map);
            missing_imports.push(missing_map);
        }

        // Build map of uniquely exported symbols across loaded modules for optional fallback.
        let mut unique_exported: HashMap<&'a str, Option<SymbolLoc>> = HashMap::new();
        for (mod_idx, local_map) in locals.iter().enumerate() {
            for (&sym_name, &assign_idx) in local_map {
                let exported = match &exports[mod_idx] {
                    None => true,
                    Some(set) => set.contains(sym_name),
                };
                if !exported {
                    continue;
                }
                let loc = SymbolLoc {
                    mod_idx,
                    assign_idx,
                };
                unique_exported
                    .entry(sym_name)
                    .and_modify(|slot| *slot = None)
                    .or_insert(Some(loc));
            }
        }

        Ok(Self {
            modules,
            module_by_name,
            locals,
            exports,
            imports,
            missing_imports,
            unique_exported,
            implicit_cross_module_fallback,
            warnings: RefCell::new(warnings),
            implicit_warned: RefCell::new(BTreeSet::new()),
        })
    }

    /// Returns a cloned snapshot of all warnings accumulated so far.
    pub fn collect_warnings(&self) -> Vec<String> {
        self.warnings.borrow().clone()
    }

    /// Returns the module definition for `mod_idx`.
    #[inline]
    pub fn module(&self, mod_idx: ModIdx) -> &'a ModuleDef {
        &self.modules[mod_idx]
    }

    /// Returns the assignment at `loc`.
    #[inline]
    pub fn assignment(&self, loc: SymbolLoc) -> &'a Assignment {
        &self.modules[loc.mod_idx].assignments[loc.assign_idx]
    }

    /// Returns `true` if `symbol` is exported from `mod_idx`.
    #[inline]
    pub fn is_exported(&self, mod_idx: ModIdx, symbol: &str) -> bool {
        match &self.exports[mod_idx] {
            None => true,
            Some(set) => set.contains(symbol),
        }
    }

    /// Resolves a `DefinedRef` (`Symbol` or `Module.Symbol`) from `from_mod`.
    pub fn resolve(
        &self,
        from_mod: ModIdx,
        def: &DefinedRef,
        context: &str,
    ) -> Result<ResolvedSymbol, SemaError> {
        if let Some(ext_mod) = &def.module {
            let Some(&target_mod) = self.module_by_name.get(ext_mod.as_str()) else {
                return Err(SemaError::UnresolvedImport {
                    importing_module: self.modules[from_mod].name.clone(),
                    from_module: ext_mod.clone(),
                    symbol: def.name.clone(),
                    reason: format!("external module '{ext_mod}' not found"),
                });
            };
            let Some(&assign_idx) = self.locals[target_mod].get(def.name.as_str()) else {
                return Err(SemaError::UnresolvedSymbol {
                    module: ext_mod.clone(),
                    symbol: def.name.clone(),
                    context: context.to_owned(),
                });
            };
            if target_mod != from_mod && !self.is_exported(target_mod, &def.name) {
                return Err(SemaError::UnresolvedImport {
                    importing_module: self.modules[from_mod].name.clone(),
                    from_module: ext_mod.clone(),
                    symbol: def.name.clone(),
                    reason: format!("symbol '{}' is not exported by '{ext_mod}'", def.name),
                });
            }
            return Ok(ResolvedSymbol::Assignment(SymbolLoc {
                mod_idx: target_mod,
                assign_idx,
            }));
        }

        // 1. Module-local precedence (X.680 §13.16).
        if let Some(&assign_idx) = self.locals[from_mod].get(def.name.as_str()) {
            return Ok(ResolvedSymbol::Assignment(SymbolLoc {
                mod_idx: from_mod,
                assign_idx,
            }));
        }

        // 2. Resolved IMPORTS.
        if let Some(&loc) = self.imports[from_mod].get(def.name.as_str()) {
            return Ok(ResolvedSymbol::Assignment(loc));
        }

        // 3. Deferred missing import (error immediately once referenced!).
        if let Some(&from_module) = self.missing_imports[from_mod].get(def.name.as_str()) {
            return Err(SemaError::UnresolvedImport {
                importing_module: self.modules[from_mod].name.clone(),
                from_module: from_module.to_owned(),
                symbol: def.name.clone(),
                reason: format!(
                    "imported symbol '{}' is not defined in module '{}'",
                    def.name, from_module
                ),
            });
        }

        // 4. Built-in X.681 useful classes (auto-imported per Annex A & B).
        match def.name.as_str() {
            "TYPE-IDENTIFIER" => return Ok(ResolvedSymbol::BuiltinClass(BuiltinClass::TypeIdentifier)),
            "ABSTRACT-SYNTAX" => return Ok(ResolvedSymbol::BuiltinClass(BuiltinClass::AbstractSyntax)),
            _ => {}
        }

        // 5. Optional fallback for real-world Wireshark/3GPP corpus files where an `IMPORTS`
        //    statement was omitted after merging duplicate definitions (e.g. `S1AP-SonTransfer-IEs.asn`
        //    referencing `MobilityInformation` uniquely exported by `S1AP-IEs`).
        if self.implicit_cross_module_fallback {
            if let Some(Some(loc)) = self.unique_exported.get(def.name.as_str()).copied() {
                if self.implicit_warned.borrow_mut().insert((from_mod, loc)) {
                    self.warnings.borrow_mut().push(format!(
                        "module '{}' implicitly resolved '{}' from '{}' without an IMPORTS clause",
                        self.modules[from_mod].name, def.name, self.modules[loc.mod_idx].name
                    ));
                }
                return Ok(ResolvedSymbol::Assignment(loc));
            }
        }

        Err(SemaError::UnresolvedSymbol {
            module: self.modules[from_mod].name.clone(),
            symbol: def.name.clone(),
            context: context.to_owned(),
        })
    }

    /// Evaluates a [`NamedNumberValue`] to `i128`.
    pub fn eval_named_number_value(
        &self,
        mod_idx: ModIdx,
        val: &NamedNumberValue,
        env: &ParamEnv,
        context: &str,
    ) -> Result<i128, SemaError> {
        match val {
            NamedNumberValue::Literal(lit) => int_literal_to_i128(lit, &self.modules[mod_idx].name, context),
            NamedNumberValue::Defined(def) => {
                let mut visited = HashSet::new();
                self.eval_defined_int(mod_idx, def, env, &[], &mut visited, context)
            }
        }
    }

    /// Evaluates an ASN.1 integer [`Value`] expression to `i128`.
    pub fn eval_int_value(
        &self,
        mod_idx: ModIdx,
        val: &Value,
        env: &ParamEnv,
        named_numbers: &[NamedNumber],
        context: &str,
    ) -> Result<i128, SemaError> {
        let mut visited = HashSet::new();
        self.eval_int_value_inner(mod_idx, val, env, named_numbers, &mut visited, context)
    }

    fn eval_int_value_inner(
        &self,
        mod_idx: ModIdx,
        val: &Value,
        env: &ParamEnv,
        named_numbers: &[NamedNumber],
        visited: &mut HashSet<SymbolLoc>,
        context: &str,
    ) -> Result<i128, SemaError> {
        match &val.kind {
            ValueKind::Integer(lit) => {
                int_literal_to_i128(lit, &self.modules[mod_idx].name, context)
            }
            ValueKind::Defined {
                target,
                params: None,
                field_path,
            } if field_path.is_empty() => {
                self.eval_defined_int(mod_idx, target, env, named_numbers, visited, context)
            }
            ValueKind::Choice {
                alternative,
                value,
            } if alternative == "local" => {
                // Handle S1AP PrivateIE-ID `local: <int>` if used as an integer key.
                self.eval_int_value_inner(mod_idx, value, env, named_numbers, visited, context)
            }
            other => Err(SemaError::ConstantEvalError {
                module: self.modules[mod_idx].name.clone(),
                context: context.to_owned(),
                message: format!("expected integer constant, found {other:?}"),
            }),
        }
    }

    fn eval_defined_int(
        &self,
        mod_idx: ModIdx,
        def: &DefinedRef,
        env: &ParamEnv,
        named_numbers: &[NamedNumber],
        visited: &mut HashSet<SymbolLoc>,
        context: &str,
    ) -> Result<i128, SemaError> {
        // 1. Check X.683 dummy parameter environment (if unqualified).
        if def.module.is_none() {
            if let Some(bound) = env.get(&def.name) {
                return match bound {
                    crate::sema::monomorph::ResolvedParam::Int(v) => Ok(*v),
                    crate::sema::monomorph::ResolvedParam::Value {
                        mod_idx: v_mod,
                        val,
                        env: v_env,
                        ..
                    } => self.eval_int_value_inner(*v_mod, val, v_env, &[], visited, context),
                    other => Err(SemaError::ConstantEvalError {
                        module: self.modules[mod_idx].name.clone(),
                        context: context.to_owned(),
                        message: format!(
                            "parameter '{}' is not an integer value (got {other:?})",
                            def.name
                        ),
                    }),
                };
            }

            // 2. Check enclosing INTEGER NamedNumberList (X.680 §19.12).
            for nn in named_numbers {
                if nn.name == def.name {
                    return self.eval_named_number_value(mod_idx, &nn.value, env, context);
                }
            }
        }

        // 3. Resolve top-level value assignment.
        let ResolvedSymbol::Assignment(loc) = self.resolve(mod_idx, def, context)? else {
            return Err(SemaError::ConstantEvalError {
                module: self.modules[mod_idx].name.clone(),
                context: context.to_owned(),
                message: format!("'{}' is a built-in CLASS, not an integer value", def.name),
            });
        };

        if !visited.insert(loc) {
            return Err(SemaError::ConstantEvalError {
                module: self.modules[mod_idx].name.clone(),
                context: context.to_owned(),
                message: format!("cyclic integer constant definition involving '{}'", def.name),
            });
        }

        let res = match self.assignment(loc) {
            Assignment::ValueOrObject(vo) => match &vo.value {
                ValueOrRawObject::Value(v) => {
                    let empty_env = ParamEnv::new();
                    self.eval_int_value_inner(loc.mod_idx, v, &empty_env, &[], visited, &vo.name)
                }
                ValueOrRawObject::RawBraced(_) => Err(SemaError::ConstantEvalError {
                    module: self.modules[loc.mod_idx].name.clone(),
                    context: context.to_owned(),
                    message: format!("'{}' is an object definition, not an integer value", vo.name),
                }),
            },
            _ => Err(SemaError::ConstantEvalError {
                module: self.modules[mod_idx].name.clone(),
                context: context.to_owned(),
                message: format!("'{}' is not a value assignment", def.name),
            }),
        };

        visited.remove(&loc);
        res
    }
}

/// Returns the declared identifier name of any top-level [`Assignment`].
#[inline]
pub fn assignment_name(assign: &Assignment) -> &str {
    match assign {
        Assignment::Type(t) => &t.name,
        Assignment::ObjectClass(c) => &c.name,
        Assignment::ValueOrObject(v) => &v.name,
        Assignment::ValueSetOrObjectSet(s) => &s.name,
    }
}

fn int_literal_to_i128(lit: &IntLiteral, module: &str, context: &str) -> Result<i128, SemaError> {
    match lit {
        IntLiteral::I128(v) => Ok(*v),
        IntLiteral::Big(s) => Err(SemaError::ConstantEvalError {
            module: module.to_owned(),
            context: context.to_owned(),
            message: format!("integer literal '{s}' exceeds 128-bit signed range"),
        }),
    }
}

// ============================================================================
// ENUMERATED Canonical Numbering & Strict Ascending Extension Validation
// (ITU-T X.680 §20.3–§20.6, X.691 §14.1)
// ============================================================================

/// Validated, canonically ordered enumeration item ready for `vasn-ir` emission.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedEnumItem {
    /// ASN.1 enumeration item identifier.
    pub name: String,
    /// Assigned integer enumeration value.
    pub value: i64,
    /// Canonical PER wire index (`0..N_root-1` for roots, `0..N_ext-1` for extensions).
    pub wire_index: u32,
    /// `true` if this item appears after `...`.
    pub is_extension: bool,
}

/// Validated enumeration layout with root items sorted canonically and extension items verified
/// strictly ascending.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedEnum {
    /// Root items sorted in ascending order of [`ResolvedEnumItem::value`] (`X.691 §14.1`).
    pub root: Vec<ResolvedEnumItem>,
    /// Extension items in textual order, verified strictly ascending (`X.680 §20.5`).
    pub additional: Vec<ResolvedEnumItem>,
    /// Whether `...` is present (or module has `EXTENSIBILITY IMPLIED`).
    pub extensible: bool,
}

/// Validates and canonically numbers an `ENUMERATED` type per ITU-T X.680 §20.3–§20.6 and X.691 §14.1.
pub fn resolve_enumerated(
    symtab: &SymbolTable<'_>,
    mod_idx: ModIdx,
    type_name: &str,
    en: &EnumeratedType,
    env: &ParamEnv,
) -> Result<ResolvedEnum, SemaError> {
    let mod_name = &symtab.module(mod_idx).name;

    // Step 1: Collect explicit root values first so auto-numbering skips them (X.680 §20.3),
    // and enforce unique enumeration identifiers across root & extensions (X.680 §20.1–§20.2).
    let mut seen_names: HashSet<&str> = HashSet::with_capacity(en.root.len() + en.additional.len());
    let mut used_root_values: BTreeSet<i128> = BTreeSet::new();
    let mut explicit_roots: Vec<Option<i128>> = Vec::with_capacity(en.root.len());

    for item in &en.root {
        if !seen_names.insert(item.name.as_str()) {
            return Err(SemaError::DuplicateEnumIdentifier {
                module: mod_name.clone(),
                type_name: type_name.to_owned(),
                item: item.name.clone(),
            });
        }
        if let Some(v) = &item.value {
            let num = symtab.eval_named_number_value(mod_idx, v, env, type_name)?;
            if !used_root_values.insert(num) {
                return Err(SemaError::DuplicateEnumValue {
                    module: mod_name.clone(),
                    type_name: type_name.to_owned(),
                    item: item.name.clone(),
                    value: num,
                });
            }
            explicit_roots.push(Some(num));
        } else {
            explicit_roots.push(None);
        }
    }

    // Step 2: Assign auto-numbered root values (smallest unused non-negative integers, X.680 §20.3).
    let mut next_auto: i128 = 0;
    let mut root_pairs: Vec<(i128, &str)> = Vec::with_capacity(en.root.len());
    for (item, maybe_val) in en.root.iter().zip(explicit_roots) {
        let num = match maybe_val {
            Some(v) => v,
            None => {
                while used_root_values.contains(&next_auto) {
                    next_auto += 1;
                }
                let assigned = next_auto;
                used_root_values.insert(assigned);
                next_auto += 1;
                assigned
            }
        };
        root_pairs.push((num, item.name.as_str()));
    }

    // Step 3: Sort root items canonically by ascending integer value (X.691 §14.1).
    root_pairs.sort_by_key(|&(v, _)| v);

    let mut root = Vec::with_capacity(root_pairs.len());
    for (wire_idx, (val, name)) in root_pairs.into_iter().enumerate() {
        let val_i64 = i64::try_from(val).map_err(|_| SemaError::ConstantEvalError {
            module: mod_name.clone(),
            context: type_name.to_owned(),
            message: format!("ENUMERATED value {val} for '{name}' overflows i64"),
        })?;
        root.push(ResolvedEnumItem {
            name: name.to_owned(),
            value: val_i64,
            wire_index: wire_idx as u32,
            is_extension: false,
        });
    }

    // Step 4: Validate and number extension additions (X.680 §20.4–§20.6).
    // Extension values MUST be strictly ascending and MUST NOT collide with any root value!
    let mut prev_ext: Option<i128> = None;
    let mut additional = Vec::with_capacity(en.additional.len());

    for (ext_idx, item) in en.additional.iter().enumerate() {
        if !seen_names.insert(item.name.as_str()) {
            return Err(SemaError::DuplicateEnumIdentifier {
                module: mod_name.clone(),
                type_name: type_name.to_owned(),
                item: item.name.clone(),
            });
        }
        let num = match &item.value {
            Some(v) => {
                let explicit = symtab.eval_named_number_value(mod_idx, v, env, type_name)?;
                if used_root_values.contains(&explicit) {
                    return Err(SemaError::DuplicateEnumValue {
                        module: mod_name.clone(),
                        type_name: type_name.to_owned(),
                        item: item.name.clone(),
                        value: explicit,
                    });
                }
                if let Some(prev) = prev_ext {
                    if explicit <= prev {
                        return Err(SemaError::NonAscendingEnumExtension {
                            module: mod_name.clone(),
                            type_name: type_name.to_owned(),
                            item: item.name.clone(),
                            value: explicit,
                            previous: prev,
                        });
                    }
                }
                explicit
            }
            None => {
                // X.680 §20.4: smallest non-negative integer greater than all prior extension
                // values and unused by root items.
                let mut candidate = match prev_ext {
                    Some(prev) => (prev + 1).max(0),
                    None => 0,
                };
                while used_root_values.contains(&candidate) {
                    candidate += 1;
                }
                candidate
            }
        };

        prev_ext = Some(num);
        let val_i64 = i64::try_from(num).map_err(|_| SemaError::ConstantEvalError {
            module: mod_name.clone(),
            context: type_name.to_owned(),
            message: format!("ENUMERATED extension value {num} for '{}' overflows i64", item.name),
        })?;
        additional.push(ResolvedEnumItem {
            name: item.name.clone(),
            value: val_i64,
            wire_index: ext_idx as u32,
            is_extension: true,
        });
    }

    let extensible = en.extensible || symtab.module(mod_idx).extensibility_implied;

    Ok(ResolvedEnum {
        root,
        additional,
        extensible,
    })
}

// ============================================================================
// COMPONENTS OF Expansion (ITU-T X.680 §25.4–§25.5)
// ============================================================================

/// A component type together with the module and parameter environment in which its type
/// expression must be resolved.
#[derive(Debug, Clone)]
pub struct ScopedComponent {
    /// Defining module index for `component`'s type expression.
    pub mod_idx: ModIdx,
    /// Parameter environment active where `component` was declared.
    pub env: ParamEnv,
    /// Component name.
    pub name: String,
    /// Component type AST.
    pub ty: Type,
    /// Optional/Default/Required modifier.
    pub modifier: crate::ast::ComponentModifier,
}

/// Expands `COMPONENTS OF Type` entries inside a `SEQUENCE` or `SET` component list, splicing
/// **root components only** per ITU-T X.680 §25.4–§25.5 (recursively, with cycle detection).
pub fn expand_component_list(
    symtab: &SymbolTable<'_>,
    mod_idx: ModIdx,
    type_name: &str,
    expect_set: bool,
    components: &[ComponentType],
    env: &ParamEnv,
) -> Result<Vec<ScopedComponent>, SemaError> {
    let mut out = Vec::with_capacity(components.len());
    let mut visiting = BTreeSet::new();
    expand_components_inner(
        symtab,
        mod_idx,
        type_name,
        expect_set,
        components,
        env,
        &mut visiting,
        &mut out,
    )?;
    Ok(out)
}

#[allow(clippy::too_many_arguments)]
fn expand_components_inner(
    symtab: &SymbolTable<'_>,
    mod_idx: ModIdx,
    type_name: &str,
    expect_set: bool,
    components: &[ComponentType],
    env: &ParamEnv,
    visiting: &mut BTreeSet<SymbolLoc>,
    out: &mut Vec<ScopedComponent>,
) -> Result<(), SemaError> {
    for comp in components {
        match comp {
            ComponentType::Named {
                name,
                ty,
                modifier,
                ..
            } => {
                out.push(ScopedComponent {
                    mod_idx,
                    env: env.clone(),
                    name: name.clone(),
                    ty: ty.clone(),
                    modifier: modifier.clone(),
                });
            }
            ComponentType::ComponentsOf { ty, .. } => {
                let (target_mod, target_env, target_ty, target_loc) =
                    resolve_components_of_target(symtab, mod_idx, type_name, ty, env, visiting)?;
                let lists = match (&target_ty.kind, expect_set) {
                    (TypeKind::Sequence(lists), false) => lists,
                    (TypeKind::Set(lists), true) => lists,
                    (other, _) => {
                        return Err(SemaError::InvalidComponentsOf {
                            module: symtab.module(mod_idx).name.clone(),
                            type_name: type_name.to_owned(),
                            message: format!(
                                "COMPONENTS OF target must be a {}, found {other:?}",
                                if expect_set { "SET" } else { "SEQUENCE" }
                            ),
                        });
                    }
                };
                // X.680 §25.5: ONLY root components (`root_before` + `root_after`), never extensions!
                expand_components_inner(
                    symtab,
                    target_mod,
                    type_name,
                    expect_set,
                    &lists.root_before,
                    &target_env,
                    visiting,
                    out,
                )?;
                expand_components_inner(
                    symtab,
                    target_mod,
                    type_name,
                    expect_set,
                    &lists.root_after,
                    &target_env,
                    visiting,
                    out,
                )?;
                if let Some(loc) = target_loc {
                    visiting.remove(&loc);
                }
            }
        }
    }
    Ok(())
}

fn resolve_components_of_target<'b>(
    symtab: &'b SymbolTable<'_>,
    mut mod_idx: ModIdx,
    type_name: &str,
    ty: &'b Type,
    env: &ParamEnv,
    visiting: &mut BTreeSet<SymbolLoc>,
) -> Result<(ModIdx, ParamEnv, Type, Option<SymbolLoc>), SemaError> {
    let mut cur_ty = ty.clone();
    let mut cur_env = env.clone();
    let mut last_loc = None;

    for _ in 0..64 {
        match &cur_ty.kind {
            TypeKind::Tagged { inner, .. } | TypeKind::EncodingPrefixed { inner, .. } => {
                cur_ty = (**inner).clone();
            }
            TypeKind::Defined { target, params } => {
                if params.is_some() {
                    return Err(SemaError::InvalidComponentsOf {
                        module: symtab.module(mod_idx).name.clone(),
                        type_name: type_name.to_owned(),
                        message: format!(
                            "parameterized COMPONENTS OF target '{}' is not supported",
                            target.name
                        ),
                    });
                }
                if target.module.is_none() {
                    if let Some(crate::sema::monomorph::ResolvedParam::Type {
                        mod_idx: p_mod,
                        ty: p_ty,
                        env: p_env,
                        ..
                    }) = cur_env.get(&target.name)
                    {
                        mod_idx = *p_mod;
                        cur_ty = p_ty.clone();
                        cur_env = p_env.clone();
                        continue;
                    }
                }
                let ResolvedSymbol::Assignment(loc) = symtab.resolve(mod_idx, target, type_name)?
                else {
                    return Err(SemaError::InvalidComponentsOf {
                        module: symtab.module(mod_idx).name.clone(),
                        type_name: type_name.to_owned(),
                        message: format!("'{}' is not a type assignment", target.name),
                    });
                };
                if !visiting.insert(loc) {
                    return Err(SemaError::InvalidComponentsOf {
                        module: symtab.module(mod_idx).name.clone(),
                        type_name: type_name.to_owned(),
                        message: format!("cyclic COMPONENTS OF involving '{}'", target.name),
                    });
                }
                last_loc = Some(loc);
                match symtab.assignment(loc) {
                    Assignment::Type(ta) => {
                        mod_idx = loc.mod_idx;
                        cur_ty = ta.ty.clone();
                        cur_env = ParamEnv::new();
                    }
                    _ => {
                        return Err(SemaError::InvalidComponentsOf {
                            module: symtab.module(mod_idx).name.clone(),
                            type_name: type_name.to_owned(),
                            message: format!("'{}' is not a type assignment", target.name),
                        });
                    }
                }
            }
            _ => return Ok((mod_idx, cur_env, cur_ty, last_loc)),
        }
    }

    Err(SemaError::InvalidComponentsOf {
        module: symtab.module(mod_idx).name.clone(),
        type_name: type_name.to_owned(),
        message: "COMPONENTS OF indirection depth exceeded".to_owned(),
    })
}

/// Evaluates an ASN.1 `ENUMERATED` or `INTEGER` identifier value (e.g., S1AP `Criticality`:
/// `reject=0`, `ignore=1`, `notify=2`) to a `u8` criticality code, if resolvable.
pub fn eval_criticality_u8(
    symtab: &SymbolTable<'_>,
    val_mod: ModIdx,
    val: &Value,
    gov_mod: ModIdx,
    gov_ty: &Type,
    env: &ParamEnv,
) -> Option<u8> {
    if let Ok(n) = symtab.eval_int_value(val_mod, val, env, &[], "criticality") {
        return u8::try_from(n).ok();
    }
    let ValueKind::Defined {
        target,
        params: None,
        field_path,
    } = &val.kind
    else {
        return None;
    };
    if !field_path.is_empty() {
        return None;
    }

    // Resolve governing type to an ENUMERATED and look up the identifier's canonical value.
    let mut cur_mod = gov_mod;
    let mut cur_ty = gov_ty;
    for _ in 0..16 {
        match &cur_ty.kind {
            TypeKind::Enumerated(en) => {
                if let Ok(resolved) = resolve_enumerated(symtab, cur_mod, "Criticality", en, &ParamEnv::new()) {
                    for item in resolved.root.iter().chain(resolved.additional.iter()) {
                        if item.name == target.name {
                            return u8::try_from(item.value).ok();
                        }
                    }
                }
                return None;
            }
            TypeKind::Defined {
                target: ty_ref,
                params: None,
            } => {
                if let Ok(ResolvedSymbol::Assignment(loc)) = symtab.resolve(cur_mod, ty_ref, "criticality") {
                    if let Assignment::Type(ta) = symtab.assignment(loc) {
                        cur_mod = loc.mod_idx;
                        cur_ty = &ta.ty;
                        continue;
                    }
                }
                return None;
            }
            TypeKind::Tagged { inner, .. } => {
                cur_ty = inner;
            }
            _ => return None,
        }
    }
    None
}

/// Helper to build a canonical map from symbol name to `BTreeMap` if needed for debugging.
#[allow(dead_code)]
pub fn module_names(symtab: &SymbolTable<'_>) -> BTreeMap<ModIdx, String> {
    symtab
        .modules
        .iter()
        .enumerate()
        .map(|(i, m)| (i, m.name.clone()))
        .collect()
}
