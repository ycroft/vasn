//! Deterministic, collision-free Rust identifier mangling and symbol registry (`NameRegistry`).
//!
//! Depends strictly on [`RuleIrView`] and frozen Phase 1 [`DataModel`] (independent of Phase 2/3,
//! zero access to raw `IrTables::members` or `model.flat_ie`).

use std::collections::{BTreeMap, BTreeSet};

use vasn_ir::TypeId;

use crate::codegen::ir_view::RuleIrView;
use crate::codegen::model::{DataModel, LogicalType};

const RUST_KEYWORDS: &[&str] = &[
    "as", "async", "await", "break", "const", "continue", "crate", "dyn", "else", "enum",
    "extern", "false", "fn", "for", "if", "impl", "in", "let", "loop", "match", "mod", "move",
    "mut", "pub", "ref", "return", "self", "Self", "static", "struct", "super", "trait", "true",
    "type", "unsafe", "use", "where", "while", "abstract", "become", "box", "do", "final", "gen",
    "macro", "override", "priv", "try", "typeof", "unsized", "virtual", "yield",
];

const RESERVED_TYPE_NAMES: &[&str] = &[
    "Option",
    "Result",
    "Some",
    "None",
    "Ok",
    "Err",
    "Copy",
    "Clone",
    "Debug",
    "PartialEq",
    "Eq",
    "Default",
    "BitReader",
    "BitWriter",
    "PaddedSlice",
    "BumpArena",
    "FixedVec",
    "AsnOpt",
    "BitSlice",
    "OptSlice",
    "OptStr",
    "OptBitSlice",
    "SmallBitString",
    "SmallBitString8",
    "SmallBitString16",
    "SmallBitString32",
    "SmallBitString64",
    "OptSmallBitString",
    "OptSmallBitString8",
    "OptSmallBitString16",
    "OptSmallBitString32",
    "OptSmallBitString64",
    "OptUnitFlag",
    "ZeroUnitEnum",
    "CodecError",
    "OpenTypeLenPredictor",
    "EnumIndex",
    "IrTables",
    "IocTables",
    "IocSetId",
    "IocLookupResult",
    "TypeId",
    "StructLayout",
    "FieldLayoutEntry",
    "FieldLayoutFlags",
    "FieldStorageKind",
    "CustomCodecMeta",
    "CustomDecodeDispatchFn",
    "CustomEncodeDispatchFn",
    "BitWindowRunDesc",
    "BitWindowSlot",
    "BitWindowSlotKind",
    "BitWindowSlotFlags",
    "SeqOfTableDesc",
    "SeqOfTableFlags",
    "BatchIntDesc",
    "BatchIntElemKind",
    "BatchIntFlags",
    "NO_EXT_DESC",
    "ExtItemFlags",
    "ExtItemDesc",
    "StructExtDesc",
    "ChoiceUnknownExtPayload",
    "ChoiceUnknownExtRepr",
    "ChoiceLayoutFlags",
    "ChoiceLayout",
    "OpenTypeUnknownPayload",
    "OpenTypeUnknownRepr",
    "IocKeyKind",
    "IocTableFlags",
    "IocTableLayout",
    "FieldOptionalKind",
    "AperTableSchema",
    "UperTableSchema",
    "RawProtocolIe",
    "RawExtContainer",
    "FlatSingleIeFlags",
    "FlatSingleIeDesc",
    "FlatIeItemMeta",
    "FlatIeContainerFlags",
    "FlatIeContainerLayout",
    "FlatChoiceExtLayout",
    "FlatPduEnvelopeFlags",
    "FlatPduEnvelopeLayout",
    "AperFlatIeTables",
    "FlatIeOps",
    "APER_FLAT_IE_OPS",
];

/// Splits an ASN.1 identifier (including 3GPP camelCase acronyms like `pLMNidentity`, `eNB-ID`,
/// `S1AP-PDU`, `UL-CCCH-Message`, `ProtocolIE-Field<S1SetupRequestIEs>`) into clean words.
fn split_asn_words(raw: &str) -> Vec<String> {
    let mut words = Vec::new();
    for seg in raw.split(|c: char| !c.is_ascii_alphanumeric()) {
        if seg.is_empty() {
            continue;
        }
        let chars: Vec<char> = seg.chars().collect();
        let n = chars.len();
        let mut start = 0usize;
        for i in 1..n {
            let prev = chars[i - 1];
            let cur = chars[i];
            let next_is_lower = i + 1 < n && chars[i + 1].is_ascii_lowercase();

            // Special 3GPP ASN.1 acronym rule: `pLMNidentity`, `eNB`, `iE`, `tAC` have a single
            // leading lowercase letter attached to an uppercase acronym — do NOT split between
            // index 0 (lowercase) and index 1 (uppercase) when index 1 is followed by another
            // uppercase or end-of-segment!
            if i == 1
                && start == 0
                && prev.is_ascii_lowercase()
                && cur.is_ascii_uppercase()
                && (i + 1 == n || chars[i + 1].is_ascii_uppercase())
            {
                continue;
            }

            let is_plural_acronym_tail = prev.is_ascii_uppercase()
                && cur.is_ascii_uppercase()
                && i + 2 == n
                && chars[i + 1] == 's';

            let split_here = (prev.is_ascii_lowercase() && cur.is_ascii_uppercase())
                || (prev.is_ascii_uppercase()
                    && cur.is_ascii_uppercase()
                    && next_is_lower
                    && !is_plural_acronym_tail)
                || (prev.is_ascii_digit() && cur.is_ascii_uppercase() && next_is_lower);

            if split_here {
                let w: String = chars[start..i].iter().collect();
                if !w.is_empty() {
                    words.push(w);
                }
                start = i;
            }
        }
        let tail: String = chars[start..n].iter().collect();
        if !tail.is_empty() {
            words.push(tail);
        }
    }
    words
}

/// Converts an ASN.1 name into a valid Rust PascalCase identifier (escaping keywords).
pub fn to_pascal_case(raw: &str) -> String {
    let words = split_asn_words(raw);
    let mut out = String::new();
    for w in words {
        let mut chars = w.chars();
        if let Some(first) = chars.next() {
            out.push(first.to_ascii_uppercase());
            for c in chars {
                out.push(c.to_ascii_lowercase());
            }
        }
    }
    if out.is_empty() {
        out.push_str("Anon");
    }
    if out.as_bytes()[0].is_ascii_digit() {
        out.insert(0, 'V');
    }
    if RUST_KEYWORDS.contains(&out.as_str()) {
        out.push('_');
    }
    out
}

/// Converts an ASN.1 name into a valid Rust snake_case identifier (escaping keywords).
pub fn to_snake_case(raw: &str) -> String {
    let words = split_asn_words(raw);
    let mut out = String::new();
    for (idx, w) in words.iter().enumerate() {
        if idx > 0 {
            out.push('_');
        }
        for c in w.chars() {
            out.push(c.to_ascii_lowercase());
        }
    }
    if out.is_empty() {
        out.push_str("field");
    }
    if out.as_bytes()[0].is_ascii_digit() {
        out.insert_str(0, "f_");
    }
    if RUST_KEYWORDS.contains(&out.as_str()) {
        out.push('_');
    }
    out
}

/// Collision-free Rust symbol registry for a generated module.
#[derive(Clone, Debug, Default)]
pub struct NameRegistry {
    /// Rust PascalCase type name for nominal emitted types and named `pub type` aliases.
    pub type_names: BTreeMap<TypeId, String>,
    /// Snake-case Rust field names for each `Sequence`/`Set` (indexed by `member_offset`).
    pub field_names: BTreeMap<TypeId, Vec<String>>,
    /// PascalCase variant names for each `Choice` (indexed by `member_offset`).
    pub choice_variants: BTreeMap<TypeId, Vec<String>>,
    /// PascalCase variant names for each `Enumerated` (indexed by `enum_offset`).
    pub enum_variants: BTreeMap<TypeId, Vec<String>>,
    /// PascalCase variant names for each non-empty `OpenType` (parallel to `OpenTypeModel::entries`).
    pub open_type_variants: BTreeMap<TypeId, Vec<(i64, TypeId, String)>>,
    /// Top-level `pub type` aliases to emit (`Alias`, named primitive/`SequenceOf`, or L3 empty ext).
    pub type_aliases: Vec<TypeId>,
    /// Snake-case Rust field names for each flattened L2/L3 `FlatIeContainer` (declaration order).
    pub flat_container_fields: BTreeMap<TypeId, Vec<String>>,
    /// PascalCase variant names for each flattened L1 `FlatChoiceExt` (`regular + promoted`).
    pub flat_choice_variants: BTreeMap<TypeId, Vec<String>>,
    /// PascalCase variant names for each flattened top-level `FlatPduEnvelope` (sorted key order).
    pub flat_pdu_variants: BTreeMap<TypeId, Vec<String>>,
}

/// Strips 3GPP `ProtocolExtensionContainer<Foo-ExtIEs>` / `ProtocolIE-Container<Foo-IEs>` wrapper
/// syntax into a concise PascalCase Rust type name like `FooExt` / `FooIes`.
fn clean_flat_container_type_name(raw: &str) -> String {
    let inner = if let (Some(lt), Some(gt)) = (raw.find('<'), raw.rfind('>')) {
        if lt + 1 < gt {
            &raw[lt + 1..gt]
        } else {
            raw
        }
    } else {
        raw
    };
    let trimmed = inner.trim();
    if let Some(stem) = trimmed
        .strip_suffix("-ExtIEs")
        .or_else(|| trimmed.strip_suffix("ExtIEs"))
    {
        return format!("{}Ext", to_pascal_case(stem));
    }
    to_pascal_case(trimmed)
}

/// Strips a leading 3GPP `"id-"` prefix from an IE key identifier before casing.
fn strip_ie_id_prefix(raw: &str) -> &str {
    raw.strip_prefix("id-").unwrap_or(raw)
}

impl NameRegistry {
    /// Builds deterministic, collision-free Rust names for all active types in `model`.
    pub fn build(ir: &RuleIrView<'_>, model: &DataModel) -> Self {
        let mut reg = Self::default();
        let mut used_types: BTreeSet<String> = RESERVED_TYPE_NAMES
            .iter()
            .map(|s| (*s).to_owned())
            .collect();

        // Assign names to top-level named nominal types first (those without `.` in debug name),
        // then anonymous/inline nominal types, then named `pub type` aliases.
        let mut nominal_named = Vec::new();
        let mut nominal_inline = Vec::new();
        let mut alias_candidates = Vec::new();

        for (tid, ltype) in model.active_types() {
            let raw_name = ir.type_name(tid);
            if matches!(ltype, LogicalType::FlatEmptyExt) {
                alias_candidates.push(tid);
                continue;
            }
            if ltype.is_nominal() {
                if raw_name.is_some_and(|n| !n.contains('.')) {
                    nominal_named.push(tid);
                } else {
                    nominal_inline.push(tid);
                }
            } else if let Some(n) = raw_name {
                // Top-level named non-nominal types get `pub type` aliases if not anonymous paths.
                if !n.contains('.') && !n.contains('<') {
                    alias_candidates.push(tid);
                }
            }
        }

        let assign_unique_type =
            |tid: TypeId,
             used_types: &mut BTreeSet<String>,
             type_names: &mut BTreeMap<TypeId, String>| {
                let raw_name = ir.type_name(tid);
                let is_flat_ext_or_seqof = match model.logical_type(tid) {
                    Some(LogicalType::FlatEmptyExt) => true,
                    Some(LogicalType::FlatIeContainer(c)) => c.seq_of_tid == tid,
                    _ => false,
                };
                let base = match raw_name {
                    Some(n) if is_flat_ext_or_seqof => clean_flat_container_type_name(n),
                    Some(n) => to_pascal_case(n),
                    None => format!("AsnType{}", tid.as_u32()),
                };
                let candidate = if !used_types.contains(&base) {
                    base
                } else {
                    let mod_prefix = ir
                        .type_module(tid)
                        .map(to_pascal_case)
                        .unwrap_or_default();
                    let prefixed = format!("{mod_prefix}{base}");
                    if !mod_prefix.is_empty() && !used_types.contains(&prefixed) {
                        prefixed
                    } else {
                        let mut disambig = format!("{base}T{}", tid.as_u32());
                        let mut n = 1usize;
                        while used_types.contains(&disambig) {
                            disambig = format!("{base}T{}_{n}", tid.as_u32());
                            n += 1;
                        }
                        disambig
                    }
                };
                used_types.insert(candidate.clone());
                type_names.insert(tid, candidate);
            };

        for tid in nominal_named {
            assign_unique_type(tid, &mut used_types, &mut reg.type_names);
        }
        for tid in nominal_inline {
            assign_unique_type(tid, &mut used_types, &mut reg.type_names);
        }
        for tid in alias_candidates {
            // Skip self-aliases where the target concrete type already claimed the exact name.
            let target = ir.resolve_alias(tid);
            if target != tid && model.is_nominal(target) {
                let raw_name = ir.type_name(tid).unwrap_or("");
                let base = to_pascal_case(raw_name);
                if reg.type_names.get(&target).is_some_and(|t| t == &base) {
                    continue;
                }
            }
            assign_unique_type(tid, &mut used_types, &mut reg.type_names);
            reg.type_aliases.push(tid);
        }

        // Assign member/variant names per nominal type.
        for (tid, ltype) in model.active_types() {
            match ltype {
                LogicalType::FlatIeContainer(c) => {
                    let mut used = BTreeSet::new();
                    if c.extensible {
                        used.insert("unknown_ies".to_owned());
                    }
                    let mut fields = Vec::with_capacity(c.entries.len());
                    for (idx, e) in c.entries.iter().enumerate() {
                        let base = e
                            .key_name
                            .as_deref()
                            .map(|k| to_snake_case(strip_ie_id_prefix(k)))
                            .or_else(|| ir.type_name(e.target_tid).map(to_snake_case))
                            .unwrap_or_else(|| format!("ie_{}", e.id));
                        fields.push(make_unique(&base, &mut used, idx));
                    }
                    reg.flat_container_fields.insert(tid, fields);
                }
                LogicalType::FlatChoiceExt(ch) => {
                    let start = ch.members_start as usize;
                    let mut used = BTreeSet::new();
                    used.insert("UnknownExt".to_owned());
                    let mut variants =
                        Vec::with_capacity(ch.regular_arms.len() + ch.ext_entries.len());
                    for (pos, arm) in ch.regular_arms.iter().enumerate() {
                        let raw = ir.member_name(start + arm.member_offset);
                        let base = match raw {
                            Some(n) => to_pascal_case(n),
                            None => format!("Alt{pos}"),
                        };
                        variants.push(make_unique(&base, &mut used, pos));
                    }
                    for (k, e) in ch.ext_entries.iter().enumerate() {
                        let base = e
                            .key_name
                            .as_deref()
                            .map(|kn| to_pascal_case(strip_ie_id_prefix(kn)))
                            .or_else(|| {
                                let concrete = ir.resolve_alias(e.target_tid);
                                reg.type_names
                                    .get(&concrete)
                                    .cloned()
                                    .or_else(|| ir.type_name(e.target_tid).map(to_pascal_case))
                            })
                            .unwrap_or_else(|| format!("ExtId{}", e.id));
                        variants.push(make_unique(&base, &mut used, k));
                    }
                    reg.flat_choice_variants.insert(tid, variants);
                }
                LogicalType::FlatPduEnvelope(env) => {
                    let mut used = BTreeSet::new();
                    used.insert("Unknown".to_owned());
                    let mut variants = Vec::with_capacity(env.entries.len());
                    for (idx, e) in env.entries.iter().enumerate() {
                        let concrete = ir.resolve_alias(e.target_tid);
                        let base = reg
                            .type_names
                            .get(&concrete)
                            .cloned()
                            .or_else(|| ir.type_name(e.target_tid).map(to_pascal_case))
                            .or_else(|| {
                                e.key_name
                                    .as_deref()
                                    .map(|kn| to_pascal_case(strip_ie_id_prefix(kn)))
                            })
                            .unwrap_or_else(|| format!("Proc{}", e.id));
                        variants.push(make_unique(&base, &mut used, idx));
                    }
                    reg.flat_pdu_variants.insert(tid, variants);
                }
                LogicalType::Struct(s) => {
                    let start = s.members_start as usize;
                    let total = s.total_field_count;
                    let mut used = BTreeSet::new();
                    let mut fields = Vec::with_capacity(total);
                    for offset in 0..total {
                        let raw = ir.member_name(start + offset);
                        let base = match raw {
                            Some(n) => to_snake_case(n),
                            None => format!("field_{offset}"),
                        };
                        fields.push(make_unique(&base, &mut used, offset));
                    }
                    reg.field_names.insert(tid, fields);
                }
                LogicalType::Choice(c) => {
                    let start = c.members_start as usize;
                    let total = c.root_arms.len() + c.ext_arms.len();
                    let mut used = BTreeSet::new();
                    if c.extensible {
                        used.insert("UnknownExt".to_owned());
                    }
                    let mut variants = Vec::with_capacity(total);
                    for offset in 0..total {
                        let raw = ir.member_name(start + offset);
                        let base = match raw {
                            Some(n) => to_pascal_case(n),
                            None => format!("Alt{offset}"),
                        };
                        variants.push(make_unique(&base, &mut used, offset));
                    }
                    reg.choice_variants.insert(tid, variants);
                }
                LogicalType::Enum(e) => {
                    let start = e.values_start as usize;
                    let total = usize::from(e.root_count) + usize::from(e.ext_count);
                    let mut used = BTreeSet::new();
                    if e.extensible {
                        used.insert("UnknownExt".to_owned());
                    }
                    let mut variants = Vec::with_capacity(total);
                    for offset in 0..total {
                        let raw = ir.enum_item_name(start + offset);
                        let base = match raw {
                            Some(n) => to_pascal_case(n),
                            None => format!("Item{offset}"),
                        };
                        variants.push(make_unique(&base, &mut used, offset));
                    }
                    reg.enum_variants.insert(tid, variants);
                }
                LogicalType::KeyedOpenType(ot) => {
                    let mut used = BTreeSet::new();
                    if ot.extensible {
                        used.insert("Unknown".to_owned());
                    }
                    let mut variants = Vec::with_capacity(ot.entries.len());
                    for entry in &ot.entries {
                        let base = reg
                            .type_names
                            .get(&entry.concrete_tid)
                            .cloned()
                            .or_else(|| ir.type_name(entry.target_tid).map(to_pascal_case))
                            .unwrap_or_else(|| format!("Id{}", entry.key.unsigned_abs()));
                        let name = if used.insert(base.clone()) {
                            base
                        } else {
                            let suffix = if entry.key < 0 {
                                format!("Neg{}", entry.key.unsigned_abs())
                            } else {
                                format!("{}", entry.key)
                            };
                            let mut cand = format!("{base}Id{suffix}");
                            let mut n = 1usize;
                            while !used.insert(cand.clone()) {
                                cand = format!("{base}Id{suffix}_{n}");
                                n += 1;
                            }
                            cand
                        };
                        variants.push((entry.key, entry.target_tid, name));
                    }
                    reg.open_type_variants.insert(tid, variants);
                }
                _ => {}
            }
        }

        reg
    }

    /// Returns the Rust type name for a nominal type `tid`.
    pub fn type_name(&self, tid: TypeId) -> &str {
        self.type_names
            .get(&tid)
            .map(String::as_str)
            .unwrap_or("Anon")
    }
}

fn make_unique(base: &str, used: &mut BTreeSet<String>, fallback_idx: usize) -> String {
    if used.insert(base.to_owned()) {
        return base.to_owned();
    }
    let mut cand = format!("{base}_{fallback_idx}");
    let mut extra = 1usize;
    while !used.insert(cand.clone()) {
        cand = format!("{base}_{fallback_idx}_{extra}");
        extra += 1;
    }
    cand
}
