//! ITU-T X.682 constraint resolution, X.691 §10.2 canonical tag ordering, and X.691 §10.3
//! effective PER-visible constraint computation (`INTEGER`, `SIZE`, `FROM(...)`, `CONTAINING`,
//! and `ComponentRelationConstraint` `@` / `@.` scoping).

use std::collections::BTreeSet;

use vasn_ir::{AlphabetCompactFlags, TagClass as IrTagClass, TypeKind as IrTypeKind, pack_canonical_tag};

use crate::ast::{
    Assignment, AtNotation, AtScope, Constraint, ConstraintSpec, ElementSetSpec, ElementSetSpecs,
    NamedNumber, ObjectSet, RangeEndpoint, RestrictedStringKind, SetAssignmentBody, SubtypeElement,
    TagClass as AstTagClass, TagDefault, Type, TypeKind, Value, ValueKind,
};
use crate::sema::error::SemaError;
use crate::sema::monomorph::ParamEnv;
use crate::sema::resolver::{ModIdx, ResolvedSymbol, SymbolTable};

/// Effective PER-visible integer value constraint (`X.691 §10.3.18–§10.3.21`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct EffectiveIntConstraint {
    /// Inclusive lower bound (`None` = `MIN` / unbounded below).
    pub lb: Option<i128>,
    /// Inclusive upper bound (`None` = `MAX` / unbounded above).
    pub ub: Option<i128>,
    /// Whether a PER-visible extension marker `...` is active.
    pub extensible: bool,
    /// Whether any PER-visible bound is active.
    pub has_constraint: bool,
}

impl EffectiveIntConstraint {
    /// Applies a single serial constraint (`T (C1)(C2)`) per X.691 §10.3.20.
    pub fn apply_serial(
        &mut self,
        next_visible: bool,
        next_lb: Option<i128>,
        next_ub: Option<i128>,
        next_ext: bool,
    ) {
        if next_visible {
            self.lb = match (self.lb, next_lb) {
                (Some(a), Some(b)) => Some(a.max(b)),
                (Some(a), None) => Some(a),
                (None, Some(b)) => Some(b),
                (None, None) => None,
            };
            self.ub = match (self.ub, next_ub) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (Some(a), None) => Some(a),
                (None, Some(b)) => Some(b),
                (None, None) => None,
            };
            self.extensible = next_ext;
            self.has_constraint = self.lb.is_some() || self.ub.is_some() || self.extensible;
        } else {
            // X.691 §10.3.20 / X.680 §50.11: serial non-PER-visible subtype constraint keeps
            // parent bounds but strips parent extensibility!
            self.extensible = false;
        }
    }
}

/// Effective PER-visible `SIZE(...)` constraint (`X.691 §10.3.9–§10.3.10`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct EffectiveSizeConstraint {
    /// Inclusive minimum length (`>= 0`; `None` if unconstrained).
    pub lb: Option<u128>,
    /// Inclusive maximum length (`None` = `MAX` / unbounded).
    pub ub: Option<u128>,
    /// Whether a PER-visible extension marker `...` applies to the size constraint.
    pub extensible: bool,
    /// Whether a PER-visible `SIZE(...)` constraint was present.
    pub has_size: bool,
}

/// Effective PER-visible permitted alphabet (`X.691 §30.5.2–§30.5.4`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectiveAlphabet {
    /// `Some(sorted_chars)` if restricted via a non-extensible `FROM(...)`; `None` for built-in default.
    pub custom_chars: Option<Vec<u32>>,
    /// APER character bit-width `b_A` (power of 2 `>= ceil(log2(N))`).
    pub aper_bits: u8,
    /// UPER character bit-width `b_U = ceil(log2(N))`.
    pub uper_bits: u8,
    /// Compaction flags (`AlphabetCompactFlags::APER`, `AlphabetCompactFlags::UPER`).
    pub compacted: u8,
    /// Maximum Unicode/ISO-646 codepoint in the effective alphabet.
    pub max_code: u32,
}

impl EffectiveAlphabet {
    /// Returns the built-in unconstrained alphabet metrics per X.691 §30.5.2–§30.5.4.
    pub fn builtin_for(kind: IrTypeKind) -> Self {
        match kind {
            IrTypeKind::NumericString => Self {
                custom_chars: None,
                aper_bits: 4,
                uper_bits: 4,
                compacted: AlphabetCompactFlags::APER | AlphabetCompactFlags::UPER,
                max_code: b'9' as u32,
            },
            IrTypeKind::PrintableString => Self {
                custom_chars: None,
                aper_bits: 8,
                uper_bits: 7,
                compacted: AlphabetCompactFlags::NONE,
                max_code: b'z' as u32,
            },
            IrTypeKind::VisibleString => Self {
                custom_chars: None,
                aper_bits: 8,
                uper_bits: 7,
                compacted: AlphabetCompactFlags::NONE,
                max_code: 126,
            },
            IrTypeKind::IA5String => Self {
                custom_chars: None,
                aper_bits: 8,
                uper_bits: 7,
                compacted: AlphabetCompactFlags::NONE,
                max_code: 127,
            },
            IrTypeKind::BmpString => Self {
                custom_chars: None,
                aper_bits: 16,
                uper_bits: 16,
                compacted: AlphabetCompactFlags::NONE,
                max_code: 65_535,
            },
            IrTypeKind::UniversalString => Self {
                custom_chars: None,
                aper_bits: 32,
                uper_bits: 32,
                compacted: AlphabetCompactFlags::NONE,
                max_code: 0x10_FFFF,
            },
            _ => Self {
                custom_chars: None,
                aper_bits: 8,
                uper_bits: 8,
                compacted: AlphabetCompactFlags::NONE,
                max_code: 255,
            },
        }
    }

    /// Computes exact APER & UPER widths and independent compaction flags from a sorted,
    /// deduplicated custom codepoint list (`X.691 §30.5.2–§30.5.4`).
    pub fn from_custom_chars(chars: Vec<u32>) -> Self {
        let n = chars.len() as u32;
        let max_code = chars.last().copied().unwrap_or(0);
        let uper_bits: u8 = if n <= 1 {
            0
        } else {
            (32 - (n - 1).leading_zeros()) as u8
        };
        let aper_bits: u8 = next_power_of_two_bits(uper_bits);

        let mut compacted = AlphabetCompactFlags::NONE;
        if aper_bits < 32 && ((1u64 << aper_bits) - 1) < u64::from(max_code) {
            compacted |= AlphabetCompactFlags::APER;
        }
        if uper_bits < 32 && ((1u64 << uper_bits) - 1) < u64::from(max_code) {
            compacted |= AlphabetCompactFlags::UPER;
        }

        Self {
            custom_chars: Some(chars),
            aper_bits,
            uper_bits,
            compacted,
            max_code,
        }
    }
}

/// Computes `b_A` = smallest power of 2 `>= b_U` (`0 -> 0`, `1 -> 1`, `2 -> 2`, `3..=4 -> 4`,
/// `5..=8 -> 8`, `9..=16 -> 16`, `17..=32 -> 32`) per X.691 §30.5.2.
#[inline]
pub const fn next_power_of_two_bits(b_u: u8) -> u8 {
    match b_u {
        0 => 0,
        1 => 1,
        2 => 2,
        3..=4 => 4,
        5..=8 => 8,
        9..=16 => 16,
        _ => 32,
    }
}

/// Computes the effective PER-visible integer constraint across a serial chain of constraints.
pub fn compute_effective_int_constraint(
    symtab: &SymbolTable<'_>,
    constraints: &[(ModIdx, &Constraint, &ParamEnv)],
    named_numbers: &[NamedNumber],
    context: &str,
) -> Result<EffectiveIntConstraint, SemaError> {
    let mut eff = EffectiveIntConstraint::default();

    for &(mod_idx, constraint, env) in constraints {
        match &constraint.spec {
            ConstraintSpec::Subtype(specs) => {
                let eval = eval_int_element_set_specs(symtab, mod_idx, specs, env, named_numbers, context)?;
                eff.apply_serial(eval.per_visible, eval.lb, eval.ub, eval.extensible);
            }
            // X.680 §50.11 Note, X.691 §10.3.3–§10.3.5: GeneralConstraints (table, component
            // relation, user-defined, contents) do NOT narrow bounds and do NOT strip extensibility!
            ConstraintSpec::SimpleTable(_)
            | ConstraintSpec::ComponentRelation { .. }
            | ConstraintSpec::UserDefined { .. }
            | ConstraintSpec::Contents { .. } => {}
        }
    }

    if let (Some(lb), Some(ub)) = (eff.lb, eff.ub) {
        if lb > ub {
            let mod_name = constraints
                .first()
                .map(|(m, _, _)| symtab.module(*m).name.clone())
                .unwrap_or_default();
            return Err(SemaError::InvalidConstraint {
                module: mod_name,
                context: context.to_owned(),
                message: format!("empty/inverted integer range ({lb}..{ub})"),
            });
        }
    }

    Ok(eff)
}

#[derive(Debug, Clone, Copy)]
struct IntSetEval {
    lb: Option<i128>,
    ub: Option<i128>,
    extensible: bool,
    per_visible: bool,
}

fn eval_int_element_set_specs(
    symtab: &SymbolTable<'_>,
    mod_idx: ModIdx,
    specs: &ElementSetSpecs,
    env: &ParamEnv,
    named_numbers: &[NamedNumber],
    context: &str,
) -> Result<IntSetEval, SemaError> {
    let root = eval_int_element_set_spec(symtab, mod_idx, &specs.root, env, named_numbers, context)?;
    Ok(IntSetEval {
        lb: root.lb,
        ub: root.ub,
        extensible: root.per_visible && specs.extensible,
        per_visible: root.per_visible,
    })
}

fn eval_int_element_set_spec(
    symtab: &SymbolTable<'_>,
    mod_idx: ModIdx,
    spec: &ElementSetSpec,
    env: &ParamEnv,
    named_numbers: &[NamedNumber],
    context: &str,
) -> Result<IntSetEval, SemaError> {
    match spec {
        ElementSetSpec::Union(items) => {
            let mut lb: Option<i128> = None;
            let mut ub: Option<i128> = None;
            let mut has_any = false;
            for item in items {
                let sub = eval_int_element_set_spec(symtab, mod_idx, item, env, named_numbers, context)?;
                // X.691 §10.3.21: If ANY operand of a UNION is non-PER-visible, entire UNION is non-PER-visible!
                if !sub.per_visible {
                    return Ok(IntSetEval {
                        lb: None,
                        ub: None,
                        extensible: false,
                        per_visible: false,
                    });
                }
                if !has_any {
                    lb = sub.lb;
                    ub = sub.ub;
                    has_any = true;
                } else {
                    lb = match (lb, sub.lb) {
                        (Some(a), Some(b)) => Some(a.min(b)),
                        _ => None, // -infinity dominates union lower bound
                    };
                    ub = match (ub, sub.ub) {
                        (Some(a), Some(b)) => Some(a.max(b)),
                        _ => None, // +infinity dominates union upper bound
                    };
                }
            }
            Ok(IntSetEval {
                lb,
                ub,
                extensible: false,
                per_visible: has_any,
            })
        }
        ElementSetSpec::Intersection(items) => {
            let mut lb: Option<i128> = None;
            let mut ub: Option<i128> = None;
            let mut any_visible = false;
            for item in items {
                let sub = eval_int_element_set_spec(symtab, mod_idx, item, env, named_numbers, context)?;
                // X.691 §10.3.21: Non-PER-visible operands in INTERSECTION are ignored.
                if !sub.per_visible {
                    continue;
                }
                if !any_visible {
                    lb = sub.lb;
                    ub = sub.ub;
                    any_visible = true;
                } else {
                    lb = match (lb, sub.lb) {
                        (Some(a), Some(b)) => Some(a.max(b)),
                        (Some(a), None) => Some(a),
                        (None, Some(b)) => Some(b),
                        (None, None) => None,
                    };
                    ub = match (ub, sub.ub) {
                        (Some(a), Some(b)) => Some(a.min(b)),
                        (Some(a), None) => Some(a),
                        (None, Some(b)) => Some(b),
                        (None, None) => None,
                    };
                }
            }
            Ok(IntSetEval {
                lb,
                ub,
                extensible: false,
                per_visible: any_visible,
            })
        }
        ElementSetSpec::Except { base, .. } => {
            // X.691 §10.3.21: EXCEPT and its RHS are completely ignored for PER visibility!
            eval_int_element_set_spec(symtab, mod_idx, base, env, named_numbers, context)
        }
        ElementSetSpec::AllExcept(_) => {
            // X.691 §10.3.21: ALL EXCEPT is unbounded -> non-PER-visible!
            Ok(IntSetEval {
                lb: None,
                ub: None,
                extensible: false,
                per_visible: false,
            })
        }
        ElementSetSpec::Element(elem) => {
            eval_int_subtype_element(symtab, mod_idx, elem, env, named_numbers, context)
        }
    }
}

fn eval_int_subtype_element(
    symtab: &SymbolTable<'_>,
    mod_idx: ModIdx,
    elem: &SubtypeElement,
    env: &ParamEnv,
    named_numbers: &[NamedNumber],
    context: &str,
) -> Result<IntSetEval, SemaError> {
    match elem {
        SubtypeElement::SingleValue(val) => {
            let v = symtab.eval_int_value(mod_idx, val, env, named_numbers, context)?;
            Ok(IntSetEval {
                lb: Some(v),
                ub: Some(v),
                extensible: false,
                per_visible: true,
            })
        }
        SubtypeElement::ValueRange {
            lower,
            lower_exclusive,
            upper,
            upper_exclusive,
            ..
        } => {
            let lb = match lower {
                RangeEndpoint::Min => None,
                RangeEndpoint::Max => None,
                RangeEndpoint::Value(v) => {
                    let n = symtab.eval_int_value(mod_idx, v, env, named_numbers, context)?;
                    Some(if *lower_exclusive { n + 1 } else { n })
                }
            };
            let ub = match upper {
                RangeEndpoint::Max => None,
                RangeEndpoint::Min => None,
                RangeEndpoint::Value(v) => {
                    let n = symtab.eval_int_value(mod_idx, v, env, named_numbers, context)?;
                    Some(if *upper_exclusive { n - 1 } else { n })
                }
            };
            Ok(IntSetEval {
                lb,
                ub,
                extensible: false,
                per_visible: true,
            })
        }
        SubtypeElement::Parenthesized(inner) => {
            eval_int_element_set_spec(symtab, mod_idx, inner, env, named_numbers, context)
        }
        SubtypeElement::ContainedSubtype { ty, .. } => {
            // Resolve contained type / ValueSet assignment to extract its integer bounds.
            if let TypeKind::Defined {
                target,
                params: None,
            } = &ty.kind
            {
                if let Ok(ResolvedSymbol::Assignment(loc)) = symtab.resolve(mod_idx, target, context)
                {
                    match symtab.assignment(loc) {
                        Assignment::ValueSetOrObjectSet(sa) => {
                            if let SetAssignmentBody::ValueSet { spec, .. } = &sa.body {
                                let empty_env = ParamEnv::new();
                                return eval_int_element_set_specs(
                                    symtab,
                                    loc.mod_idx,
                                    spec,
                                    &empty_env,
                                    &[],
                                    &sa.name,
                                );
                            }
                        }
                        Assignment::Type(ta) => {
                            let empty_env = ParamEnv::new();
                            let chain: Vec<_> = ta
                                .ty
                                .constraints
                                .iter()
                                .map(|c| (loc.mod_idx, c, &empty_env))
                                .collect();
                            let eff = compute_effective_int_constraint(
                                symtab,
                                &chain,
                                &[],
                                &ta.name,
                            )?;
                            return Ok(IntSetEval {
                                lb: eff.lb,
                                ub: eff.ub,
                                extensible: false,
                                per_visible: eff.has_constraint,
                            });
                        }
                        _ => {}
                    }
                }
            }
            Ok(IntSetEval {
                lb: None,
                ub: None,
                extensible: false,
                per_visible: false,
            })
        }
        _ => Ok(IntSetEval {
            lb: None,
            ub: None,
            extensible: false,
            per_visible: false,
        }),
    }
}

/// Computes the effective PER-visible `SIZE(...)` constraint across a serial chain of constraints.
pub fn compute_effective_size_constraint(
    symtab: &SymbolTable<'_>,
    constraints: &[(ModIdx, &Constraint, &ParamEnv)],
    context: &str,
) -> Result<EffectiveSizeConstraint, SemaError> {
    let mut eff = EffectiveSizeConstraint::default();

    for &(mod_idx, constraint, env) in constraints {
        let ConstraintSpec::Subtype(specs) = &constraint.spec else {
            continue;
        };
        if let Some(size_eval) = eval_size_from_specs(symtab, mod_idx, specs, env, context)? {
            if let Some(lb) = size_eval.lb {
                if lb < 0 {
                    return Err(SemaError::InvalidConstraint {
                        module: symtab.module(mod_idx).name.clone(),
                        context: context.to_owned(),
                        message: format!(
                            "SIZE constraint lower bound {lb} cannot be negative (X.680 §51.5)"
                        ),
                    });
                }
            }
            if let Some(ub) = size_eval.ub {
                if ub < 0 {
                    return Err(SemaError::InvalidConstraint {
                        module: symtab.module(mod_idx).name.clone(),
                        context: context.to_owned(),
                        message: format!(
                            "SIZE constraint upper bound {ub} cannot be negative (X.680 §51.5)"
                        ),
                    });
                }
            }
            let lb_u = size_eval.lb.map(|v| v as u128).unwrap_or(0);
            let ub_u = size_eval.ub.map(|v| v as u128);
            if eff.has_size {
                eff.lb = Some(eff.lb.unwrap_or(0).max(lb_u));
                eff.ub = match (eff.ub, ub_u) {
                    (Some(a), Some(b)) => Some(a.min(b)),
                    (Some(a), None) => Some(a),
                    (None, Some(b)) => Some(b),
                    (None, None) => None,
                };
            } else {
                eff.lb = Some(lb_u);
                eff.ub = ub_u;
                eff.has_size = true;
            }
            eff.extensible = size_eval.extensible;
        }
    }

    if let (Some(lb), Some(ub)) = (eff.lb, eff.ub) {
        if lb > ub {
            let mod_name = constraints
                .first()
                .map(|(m, _, _)| symtab.module(*m).name.clone())
                .unwrap_or_default();
            return Err(SemaError::InvalidConstraint {
                module: mod_name,
                context: context.to_owned(),
                message: format!("inverted SIZE constraint ({lb}..{ub})"),
            });
        }
    }

    Ok(eff)
}

fn eval_size_from_specs(
    symtab: &SymbolTable<'_>,
    mod_idx: ModIdx,
    specs: &ElementSetSpecs,
    env: &ParamEnv,
    context: &str,
) -> Result<Option<IntSetEval>, SemaError> {
    let Some(mut inner) = eval_size_from_spec(symtab, mod_idx, &specs.root, env, context)? else {
        return Ok(None);
    };
    inner.extensible |= specs.extensible;
    Ok(Some(inner))
}

fn eval_size_from_spec(
    symtab: &SymbolTable<'_>,
    mod_idx: ModIdx,
    spec: &ElementSetSpec,
    env: &ParamEnv,
    context: &str,
) -> Result<Option<IntSetEval>, SemaError> {
    match spec {
        ElementSetSpec::Element(elem) => match elem.as_ref() {
            SubtypeElement::Size(inner_constraint) => {
                if let ConstraintSpec::Subtype(inner_specs) = &inner_constraint.spec {
                    let ev = eval_int_element_set_specs(
                        symtab,
                        mod_idx,
                        inner_specs,
                        env,
                        &[],
                        context,
                    )?;
                    if ev.per_visible {
                        return Ok(Some(ev));
                    }
                }
                Ok(None)
            }
            SubtypeElement::Parenthesized(inner) => {
                eval_size_from_spec(symtab, mod_idx, inner, env, context)
            }
            _ => Ok(None),
        },
        ElementSetSpec::Intersection(items) => {
            let mut acc: Option<IntSetEval> = None;
            for item in items {
                if let Some(sub) = eval_size_from_spec(symtab, mod_idx, item, env, context)? {
                    acc = Some(match acc {
                        None => sub,
                        Some(prev) => IntSetEval {
                            lb: match (prev.lb, sub.lb) {
                                (Some(a), Some(b)) => Some(a.max(b)),
                                (Some(a), None) => Some(a),
                                (None, Some(b)) => Some(b),
                                (None, None) => None,
                            },
                            ub: match (prev.ub, sub.ub) {
                                (Some(a), Some(b)) => Some(a.min(b)),
                                (Some(a), None) => Some(a),
                                (None, Some(b)) => Some(b),
                                (None, None) => None,
                            },
                            extensible: prev.extensible || sub.extensible,
                            per_visible: true,
                        },
                    });
                }
            }
            Ok(acc)
        }
        ElementSetSpec::Union(items) => {
            let mut acc: Option<IntSetEval> = None;
            for item in items {
                let Some(sub) = eval_size_from_spec(symtab, mod_idx, item, env, context)? else {
                    return Ok(None);
                };
                acc = Some(match acc {
                    None => sub,
                    Some(prev) => IntSetEval {
                        lb: match (prev.lb, sub.lb) {
                            (Some(a), Some(b)) => Some(a.min(b)),
                            _ => None,
                        },
                        ub: match (prev.ub, sub.ub) {
                            (Some(a), Some(b)) => Some(a.max(b)),
                            _ => None,
                        },
                        extensible: prev.extensible || sub.extensible,
                        per_visible: true,
                    },
                });
            }
            Ok(acc)
        }
        ElementSetSpec::Except { base, .. } => {
            eval_size_from_spec(symtab, mod_idx, base, env, context)
        }
        ElementSetSpec::AllExcept(_) => Ok(None),
    }
}

/// Computes the effective PER-visible permitted alphabet for a known-multiplier character string
/// (`X.691 §10.3.11–§10.3.12`, `§30.5.2–§30.5.4`).
pub fn compute_effective_alphabet(
    kind: IrTypeKind,
    constraints: &[(ModIdx, &Constraint, &ParamEnv)],
) -> EffectiveAlphabet {
    let mut active_chars: Option<BTreeSet<u32>> = None;

    for &(_mod_idx, constraint, _env) in constraints {
        let ConstraintSpec::Subtype(specs) = &constraint.spec else {
            continue;
        };
        if let Some(from_chars) = extract_permitted_alphabet_specs(specs) {
            // Intersect with built-in character set of this known-multiplier type.
            let filtered = intersect_with_builtin_charset(kind, from_chars);
            active_chars = Some(match active_chars {
                None => filtered,
                Some(prev) => prev.intersection(&filtered).copied().collect(),
            });
        }
    }

    match active_chars {
        Some(set) if !set.is_empty() => {
            EffectiveAlphabet::from_custom_chars(set.into_iter().collect())
        }
        _ => EffectiveAlphabet::builtin_for(kind),
    }
}

fn extract_permitted_alphabet_specs(specs: &ElementSetSpecs) -> Option<BTreeSet<u32>> {
    // X.691 §10.3.11–§10.3.12: An extensible FROM(...) constraint is NOT PER-visible!
    if specs.extensible {
        return None;
    }
    extract_permitted_alphabet_spec(&specs.root)
}

fn extract_permitted_alphabet_spec(spec: &ElementSetSpec) -> Option<BTreeSet<u32>> {
    match spec {
        ElementSetSpec::Element(elem) => match elem.as_ref() {
            SubtypeElement::PermittedAlphabet(inner) => {
                let ConstraintSpec::Subtype(inner_specs) = &inner.spec else {
                    return None;
                };
                if inner_specs.extensible {
                    return None;
                }
                eval_char_set(&inner_specs.root)
            }
            SubtypeElement::Parenthesized(inner) => extract_permitted_alphabet_spec(inner),
            _ => None,
        },
        ElementSetSpec::Intersection(items) => {
            let mut acc: Option<BTreeSet<u32>> = None;
            for item in items {
                if let Some(sub) = extract_permitted_alphabet_spec(item) {
                    acc = Some(match acc {
                        None => sub,
                        Some(prev) => prev.intersection(&sub).copied().collect(),
                    });
                }
            }
            acc
        }
        ElementSetSpec::Union(items) => {
            let mut acc = BTreeSet::new();
            for item in items {
                let sub = extract_permitted_alphabet_spec(item)?;
                acc.extend(sub);
            }
            if acc.is_empty() { None } else { Some(acc) }
        }
        ElementSetSpec::Except { base, .. } => extract_permitted_alphabet_spec(base),
        ElementSetSpec::AllExcept(_) => None,
    }
}

fn eval_char_set(spec: &ElementSetSpec) -> Option<BTreeSet<u32>> {
    match spec {
        ElementSetSpec::Union(items) => {
            let mut set = BTreeSet::new();
            for item in items {
                set.extend(eval_char_set(item)?);
            }
            Some(set)
        }
        ElementSetSpec::Intersection(items) => {
            let mut acc: Option<BTreeSet<u32>> = None;
            for item in items {
                if let Some(sub) = eval_char_set(item) {
                    acc = Some(match acc {
                        None => sub,
                        Some(prev) => prev.intersection(&sub).copied().collect(),
                    });
                }
            }
            acc
        }
        ElementSetSpec::Except { base, .. } => {
            // X.691 §10.3.21: EXCEPT and its RHS are ignored for PER visibility!
            eval_char_set(base)
        }
        ElementSetSpec::AllExcept(_) => None,
        ElementSetSpec::Element(elem) => match elem.as_ref() {
            SubtypeElement::SingleValue(Value {
                kind: ValueKind::CharString(s),
                ..
            }) => {
                let mut set = BTreeSet::new();
                for ch in s.chars() {
                    set.insert(ch as u32);
                }
                Some(set)
            }
            SubtypeElement::ValueRange {
                lower:
                    RangeEndpoint::Value(Value {
                        kind: ValueKind::CharString(lo_s),
                        ..
                    }),
                lower_exclusive,
                upper:
                    RangeEndpoint::Value(Value {
                        kind: ValueKind::CharString(hi_s),
                        ..
                    }),
                upper_exclusive,
                ..
            } => {
                let lo = lo_s.chars().next()? as u32 + u32::from(*lower_exclusive);
                let hi = (hi_s.chars().next()? as u32).saturating_sub(u32::from(*upper_exclusive));
                if lo > hi || hi - lo > 65_536 {
                    return None;
                }
                Some((lo..=hi).collect())
            }
            SubtypeElement::Parenthesized(inner) => eval_char_set(inner),
            _ => None,
        },
    }
}

fn intersect_with_builtin_charset(kind: IrTypeKind, mut chars: BTreeSet<u32>) -> BTreeSet<u32> {
    chars.retain(|&cp| match kind {
        IrTypeKind::NumericString => cp == b' ' as u32 || (b'0' as u32..=b'9' as u32).contains(&cp),
        IrTypeKind::PrintableString => {
            matches!(
                cp,
                0x20 | 0x27..=0x29 | 0x2B..=0x3A | 0x3D | 0x3F | 0x41..=0x5A | 0x61..=0x7A
            )
        }
        IrTypeKind::VisibleString => (32..=126).contains(&cp),
        IrTypeKind::IA5String => cp <= 127,
        IrTypeKind::BmpString => cp <= 65_535,
        IrTypeKind::UniversalString => cp <= 0x10_FFFF,
        _ => true,
    });
    chars
}

/// Extracts the inner `Type` from any `CONTAINING T` constraint in `constraints` (X.682 §11).
pub fn find_containing_type<'a>(
    constraints: &'a [(ModIdx, &'a Constraint, &'a ParamEnv)],
) -> Option<(ModIdx, &'a Type, &'a ParamEnv)> {
    for &(mod_idx, c, env) in constraints {
        if let ConstraintSpec::Contents {
            containing: Some(inner),
            ..
        } = &c.spec
        {
            return Some((mod_idx, inner.as_ref(), env));
        }
    }
    None
}

/// Extracts a `ComponentRelationConstraint` (`({ObjectSet}{@path})`) from `constraints`, if any.
pub fn find_component_relation<'a>(
    constraints: &'a [(ModIdx, &'a Constraint, &'a ParamEnv)],
) -> Option<(ModIdx, &'a ObjectSet, &'a [AtNotation], &'a ParamEnv)> {
    for &(mod_idx, c, env) in constraints {
        if let ConstraintSpec::ComponentRelation {
            object_set,
            at_notations,
        } = &c.spec
        {
            return Some((mod_idx, object_set, at_notations.as_slice(), env));
        }
    }
    None
}

// ============================================================================
// X.682 §10.10 ComponentRelationConstraint `@` / `@.` / `@..` Scoping Stack
// ============================================================================

/// Summary of one field inside an enclosing `SEQUENCE` / `SET` for `@` resolution.
#[derive(Debug, Clone)]
pub struct EnclosingField {
    /// ASN.1 component identifier.
    pub name: String,
    /// Member index within this enclosing container (0-based among lowered members).
    pub member_idx: usize,
    /// If this component is an `ObjectClassFieldType`, its `.&fieldName` (e.g. `"&id"`).
    pub class_field: Option<String>,
}

/// Lexical enclosing construction frame pushed during type lowering (X.682 §10.10).
#[derive(Debug, Clone)]
pub enum EnclosingFrame {
    /// `SEQUENCE` or `SET` container holding named components.
    Struct {
        /// Ordered component metadata for sibling and outer-level `@` resolution.
        fields: Vec<EnclosingField>,
    },
    /// `CHOICE` container (counts as 1 level per X.682 §10.10).
    Choice,
    /// `SEQUENCE OF` or `SET OF` container (counts as 1 level per X.682 §10.10!).
    SequenceOf,
}

/// Outcome of resolving an [`AtNotation`] against the enclosing lexical container stack.
#[derive(Debug, Clone)]
pub struct ResolvedAtTarget {
    /// Name of the referenced key component (last segment of `AtNotation::path`).
    pub field_name: String,
    /// Class field name (e.g. `"&id"`, `"&procedureCode"`) if known from the referenced field.
    pub class_field: Option<String>,
    /// If the referenced key is a direct sibling in the innermost `SEQUENCE`/`SET`, its index
    /// within that container (so `key_member_offset = key_idx - self_idx`). `None` if outer-level.
    pub sibling_member_idx: Option<usize>,
}

/// Resolves an X.682 §10.10 `AtNotation` (`@id`, `@.id`, `@..id`, `@...id`) against `stack`.
pub fn resolve_at_notation(
    stack: &[EnclosingFrame],
    at: &AtNotation,
    module_name: &str,
    type_name: &str,
) -> Result<ResolvedAtTarget, SemaError> {
    let at_str = format_at_notation(at);
    let Some(first_ident) = at.path.first() else {
        return Err(SemaError::InvalidComponentRelation {
            module: module_name.to_owned(),
            type_name: type_name.to_owned(),
            at: at_str,
            message: "empty component identifier path in AtNotation".to_owned(),
        });
    };

    // Innermost enclosing SET/SEQUENCE index.
    let inner_struct_idx = stack
        .iter()
        .rposition(|f| matches!(f, EnclosingFrame::Struct { .. }));

    let target_frame_idx = match at.scope {
        AtScope::Outermost => stack
            .iter()
            .position(|f| matches!(f, EnclosingFrame::Struct { .. } | EnclosingFrame::Choice))
            .ok_or_else(|| SemaError::InvalidComponentRelation {
                module: module_name.to_owned(),
                type_name: type_name.to_owned(),
                at: at_str.clone(),
                message: "no enclosing SEQUENCE/SET/CHOICE for outermost `@` notation".to_owned(),
            })?,
        AtScope::Relative { up_levels } => {
            let inner = inner_struct_idx.ok_or_else(|| SemaError::InvalidComponentRelation {
                module: module_name.to_owned(),
                type_name: type_name.to_owned(),
                at: at_str.clone(),
                message: "no enclosing SEQUENCE/SET for relative `@.` notation".to_owned(),
            })?;
            inner
                .checked_sub(up_levels as usize)
                .ok_or_else(|| SemaError::InvalidComponentRelation {
                    module: module_name.to_owned(),
                    type_name: type_name.to_owned(),
                    at: at_str.clone(),
                    message: format!(
                        "`{at_str}` walks up {up_levels} levels, exceeding enclosing depth {inner}"
                    ),
                })?
        }
    };

    let EnclosingFrame::Struct { fields } = &stack[target_frame_idx] else {
        return Err(SemaError::InvalidComponentRelation {
            module: module_name.to_owned(),
            type_name: type_name.to_owned(),
            at: at_str,
            message: "resolved enclosing level is not a SEQUENCE/SET containing named components"
                .to_owned(),
        });
    };

    let found = fields
        .iter()
        .find(|f| f.name == *first_ident)
        .ok_or_else(|| SemaError::InvalidComponentRelation {
            module: module_name.to_owned(),
            type_name: type_name.to_owned(),
            at: at_str.clone(),
            message: format!("component '{first_ident}' not found at target enclosing level"),
        })?;

    let is_sibling = inner_struct_idx == Some(target_frame_idx) && at.path.len() == 1;
    Ok(ResolvedAtTarget {
        field_name: at.path.last().cloned().unwrap_or_else(|| first_ident.clone()),
        class_field: found.class_field.clone(),
        sibling_member_idx: if is_sibling {
            Some(found.member_idx)
        } else {
            None
        },
    })
}

fn format_at_notation(at: &AtNotation) -> String {
    let mut s = String::from("@");
    if let AtScope::Relative { up_levels } = at.scope {
        for _ in 0..=up_levels {
            s.push('.');
        }
    }
    s.push_str(&at.path.join("."));
    s
}

// ============================================================================
// X.680 §8.6 / X.691 §10.2 Canonical Tag Calculation & AUTOMATIC TAGS
// ============================================================================

/// Returns `true` if `ty` carries an explicit ASN.1 `[tag]` prefix.
#[inline]
pub fn has_explicit_tag(ty: &Type) -> bool {
    matches!(ty.kind, TypeKind::Tagged { .. })
}

/// Computes the packed canonical outermost tag `(class << 30) | tag_number` (`X.680 §8.6`,
/// `X.691 §10.2`) for `ty` in `(mod_idx, env)`.
pub fn compute_canonical_tag(
    symtab: &SymbolTable<'_>,
    mod_idx: ModIdx,
    ty: &Type,
    env: &ParamEnv,
    auto_tag_index: Option<u32>,
) -> u32 {
    if let Some(idx) = auto_tag_index {
        return pack_canonical_tag(IrTagClass::CONTEXT, idx);
    }
    compute_canonical_tag_inner(symtab, mod_idx, ty, env, 0)
}

fn compute_canonical_tag_inner(
    symtab: &SymbolTable<'_>,
    mod_idx: ModIdx,
    ty: &Type,
    env: &ParamEnv,
    depth: usize,
) -> u32 {
    if depth > 24 {
        return pack_canonical_tag(IrTagClass::UNIVERSAL, 16);
    }
    match &ty.kind {
        TypeKind::Tagged { tag, .. } => {
            let class = match tag.class {
                None => IrTagClass::CONTEXT,
                Some(AstTagClass::Universal) => IrTagClass::UNIVERSAL,
                Some(AstTagClass::Application) => IrTagClass::APPLICATION,
                Some(AstTagClass::Private) => IrTagClass::PRIVATE,
            };
            let num = symtab
                .eval_named_number_value(mod_idx, &tag.number, env, "tag")
                .ok()
                .and_then(|n| u32::try_from(n).ok())
                .unwrap_or(0);
            pack_canonical_tag(class, num)
        }
        TypeKind::EncodingPrefixed { inner, .. } => {
            compute_canonical_tag_inner(symtab, mod_idx, inner, env, depth + 1)
        }
        TypeKind::Boolean => pack_canonical_tag(IrTagClass::UNIVERSAL, 1),
        TypeKind::Integer { .. } => pack_canonical_tag(IrTagClass::UNIVERSAL, 2),
        TypeKind::BitString { .. } => pack_canonical_tag(IrTagClass::UNIVERSAL, 3),
        TypeKind::OctetString => pack_canonical_tag(IrTagClass::UNIVERSAL, 4),
        TypeKind::Null => pack_canonical_tag(IrTagClass::UNIVERSAL, 5),
        TypeKind::ObjectIdentifier => pack_canonical_tag(IrTagClass::UNIVERSAL, 6),
        TypeKind::External | TypeKind::InstanceOf { .. } => {
            pack_canonical_tag(IrTagClass::UNIVERSAL, 8)
        }
        TypeKind::Real => pack_canonical_tag(IrTagClass::UNIVERSAL, 9),
        TypeKind::Enumerated(_) => pack_canonical_tag(IrTagClass::UNIVERSAL, 10),
        TypeKind::EmbeddedPdv => pack_canonical_tag(IrTagClass::UNIVERSAL, 11),
        TypeKind::RelativeOid => pack_canonical_tag(IrTagClass::UNIVERSAL, 13),
        TypeKind::Sequence(_) | TypeKind::SequenceOf(_) => {
            pack_canonical_tag(IrTagClass::UNIVERSAL, 16)
        }
        TypeKind::Set(_) | TypeKind::SetOf(_) => pack_canonical_tag(IrTagClass::UNIVERSAL, 17),
        TypeKind::CharacterString => pack_canonical_tag(IrTagClass::UNIVERSAL, 29),
        TypeKind::OidIri => pack_canonical_tag(IrTagClass::UNIVERSAL, 35),
        TypeKind::RelativeOidIri => pack_canonical_tag(IrTagClass::UNIVERSAL, 36),
        TypeKind::RestrictedString(k) => {
            let num = match k {
                RestrictedStringKind::Utf8String => 12,
                RestrictedStringKind::Time => 14,
                RestrictedStringKind::NumericString => 18,
                RestrictedStringKind::PrintableString => 19,
                RestrictedStringKind::TeletexString | RestrictedStringKind::T61String => 20,
                RestrictedStringKind::VideotexString => 21,
                RestrictedStringKind::Ia5String => 22,
                RestrictedStringKind::UtcTime => 23,
                RestrictedStringKind::GeneralizedTime => 24,
                RestrictedStringKind::GraphicString => 25,
                RestrictedStringKind::VisibleString | RestrictedStringKind::Iso646String => 26,
                RestrictedStringKind::GeneralString => 27,
                RestrictedStringKind::UniversalString => 28,
                RestrictedStringKind::BmpString => 30,
                RestrictedStringKind::Date => 31,
                RestrictedStringKind::TimeOfDay => 32,
                RestrictedStringKind::DateTime => 33,
                RestrictedStringKind::Duration => 34,
                RestrictedStringKind::ObjectDescriptor => 7,
            };
            pack_canonical_tag(IrTagClass::UNIVERSAL, num)
        }
        TypeKind::Choice(alts) => {
            // X.691 §21, §23.3: Untagged CHOICE is ordered by the smallest outermost tag among
            // its root alternatives!
            let use_auto = symtab.module(mod_idx).tag_default == TagDefault::Automatic
                && !alts.root.iter().any(|a| has_explicit_tag(&a.ty));
            if use_auto && !alts.root.is_empty() {
                pack_canonical_tag(IrTagClass::CONTEXT, 0)
            } else {
                alts.root
                    .iter()
                    .map(|a| compute_canonical_tag_inner(symtab, mod_idx, &a.ty, env, depth + 1))
                    .min()
                    .unwrap_or_else(|| pack_canonical_tag(IrTagClass::UNIVERSAL, 0))
            }
        }
        TypeKind::Defined { target, params } => {
            if target.module.is_none() && params.is_none() {
                if let Some(crate::sema::monomorph::ResolvedParam::Type {
                    mod_idx: p_mod,
                    ty: p_ty,
                    env: p_env,
                    ..
                }) = env.get(&target.name)
                {
                    return compute_canonical_tag_inner(symtab, *p_mod, p_ty, p_env, depth + 1);
                }
            }
            if let Ok(ResolvedSymbol::Assignment(loc)) = symtab.resolve(mod_idx, target, "tag") {
                if let Assignment::Type(ta) = symtab.assignment(loc) {
                    if ta.params.is_none() {
                        let empty_env = ParamEnv::new();
                        return compute_canonical_tag_inner(
                            symtab,
                            loc.mod_idx,
                            &ta.ty,
                            &empty_env,
                            depth + 1,
                        );
                    }
                }
            }
            pack_canonical_tag(IrTagClass::UNIVERSAL, 16)
        }
        TypeKind::Selection { .. } | TypeKind::ObjectClassField { .. } => {
            pack_canonical_tag(IrTagClass::UNIVERSAL, 0)
        }
    }
}
