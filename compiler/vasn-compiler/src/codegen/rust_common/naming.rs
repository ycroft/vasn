//! Deterministic, collision-free Rust identifier mangling and symbol registry (`NameRegistry`).
//!
//! Depends strictly on `ir_query` and frozen Phase 1 [`DataModel`] (independent of Phase 2/3).

use std::collections::{BTreeMap, BTreeSet};

use vasn_ir::{IrTables, TypeId, TypeKind};

use crate::codegen::ir_query::{ioc_entries, is_nominal_type, open_type_ioc_set, resolve_alias};
use crate::codegen::model::DataModel;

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
    "FieldStorageKind",
    "CustomCodecEntry",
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

            let is_plural_acronym_tail =
                prev.is_ascii_uppercase()
                    && cur.is_ascii_uppercase()
                    && i + 2 == n
                    && chars[i + 1] == 's';

            let split_here =
                // lower -> Upper (e.g., `macroENB`, `setupRequest`)
                (prev.is_ascii_lowercase() && cur.is_ascii_uppercase())
                // Upper -> Upper followed by lower (e.g., `RRCSetup` -> `RRC` + `Setup`),
                // except pluralized acronyms like `IEs`, `TAs`, `PLMNs`
                || (prev.is_ascii_uppercase()
                    && cur.is_ascii_uppercase()
                    && next_is_lower
                    && !is_plural_acronym_tail)
                // digit -> Upper (e.g., `S1Setup` -> `S1` + `Setup`)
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
    /// Rust PascalCase type name for nominal emitted types (`Sequence`, `Set`, `Choice`,
    /// `Enumerated`, non-empty `OpenType`, flattened containers/envelopes) and named `pub type` aliases.
    pub type_names: BTreeMap<TypeId, String>,
    /// Snake-case Rust field names for each `Sequence`/`Set` (indexed by `member_offset`).
    pub field_names: BTreeMap<TypeId, Vec<String>>,
    /// PascalCase variant names for each `Choice` (indexed by `member_offset`).
    pub choice_variants: BTreeMap<TypeId, Vec<String>>,
    /// PascalCase variant names for each `Enumerated` (indexed by `enum_offset`).
    pub enum_variants: BTreeMap<TypeId, Vec<String>>,
    /// PascalCase variant names for each non-empty `OpenType` (parallel to `ioc_entries`).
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
    /// Builds deterministic, collision-free Rust names for all reachable types in `model`.
    pub fn build(tables: &IrTables<'_>, model: &DataModel) -> Self {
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

        for &tid in &model.reachable {
            if model.is_flat_suppressed(tid) {
                continue;
            }
            let raw_name = tables.debug.and_then(|d| d.type_name(tid));
            if let Some(ref fp) = model.flat_ie {
                if fp.is_flat_nominal(tid) {
                    if raw_name.is_some_and(|n| !n.contains('.')) {
                        nominal_named.push(tid);
                    } else {
                        nominal_inline.push(tid);
                    }
                    continue;
                }
                if fp.is_empty_ext(tid) {
                    alias_candidates.push(tid);
                    continue;
                }
            }
            if is_nominal_type(tables, tid) {
                if raw_name.is_some_and(|n| !n.contains('.')) {
                    nominal_named.push(tid);
                } else {
                    nominal_inline.push(tid);
                }
            } else if let Some(n) = raw_name {
                // Top-level named non-nominal types (e.g., `PLMNidentity`, `MiniMeasurementBatch`,
                // `ProtocolIE-Container<...>`) get `pub type` aliases if not anonymous field paths.
                if !n.contains('.') && !n.contains('<') {
                    alias_candidates.push(tid);
                }
            }
        }

        let assign_unique_type =
            |tid: TypeId,
             used_types: &mut BTreeSet<String>,
             type_names: &mut BTreeMap<TypeId, String>| {
                let raw_name = tables.debug.and_then(|d| d.type_name(tid));
                let is_flat_ext_or_seqof = model.flat_ie.as_ref().is_some_and(|fp| {
                    fp.is_empty_ext(tid)
                        || fp
                            .containers
                            .get(&tid)
                            .is_some_and(|c| c.seq_of_tid == tid)
                });
                let base = match raw_name {
                    Some(n) if is_flat_ext_or_seqof => clean_flat_container_type_name(n),
                    Some(n) => to_pascal_case(n),
                    None => format!("AsnType{}", tid.as_u32()),
                };
                let candidate = if !used_types.contains(&base) {
                    base
                } else {
                    let mod_prefix = tables
                        .debug
                        .and_then(|d| d.type_module(tid))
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
            let target = resolve_alias(tables, tid);
            if target != tid
                && (is_nominal_type(tables, target) || model.is_flat_nominal(target))
            {
                let raw_name = tables.debug.and_then(|d| d.type_name(tid)).unwrap_or("");
                let base = to_pascal_case(raw_name);
                if reg.type_names.get(&target).is_some_and(|t| t == &base) {
                    continue;
                }
            }
            assign_unique_type(tid, &mut used_types, &mut reg.type_names);
            reg.type_aliases.push(tid);
        }

        // Assign member/variant names per nominal type.
        for &tid in &model.reachable {
            if model.is_flat_suppressed(tid) {
                continue;
            }
            if let Some(ref fp) = model.flat_ie {
                if let Some(c) = fp.containers.get(&tid) {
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
                            .or_else(|| {
                                tables
                                    .debug
                                    .and_then(|d| d.type_name(e.target_tid))
                                    .map(to_snake_case)
                            })
                            .unwrap_or_else(|| format!("ie_{}", e.id));
                        fields.push(make_unique(&base, &mut used, idx));
                    }
                    reg.flat_container_fields.insert(tid, fields);
                    continue;
                }
                if let Some(ch) = fp.choice_exts.get(&tid) {
                    let desc = tables.aper_types[tid.index()];
                    let start = desc.payload_start as usize;
                    let mut used = BTreeSet::new();
                    used.insert("UnknownExt".to_owned());
                    let mut variants =
                        Vec::with_capacity(ch.regular_member_offsets.len() + ch.ext_entries.len());
                    for (pos, &off) in ch.regular_member_offsets.iter().enumerate() {
                        let mid = vasn_ir::MemberId::new((start + off) as u32);
                        let raw = tables.debug.and_then(|d| d.member_name(mid));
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
                                let concrete = resolve_alias(tables, e.target_tid);
                                reg.type_names.get(&concrete).cloned().or_else(|| {
                                    tables
                                        .debug
                                        .and_then(|d| d.type_name(e.target_tid))
                                        .map(to_pascal_case)
                                })
                            })
                            .unwrap_or_else(|| format!("ExtId{}", e.id));
                        variants.push(make_unique(&base, &mut used, k));
                    }
                    reg.flat_choice_variants.insert(tid, variants);
                    continue;
                }
                if let Some(env) = fp.pdu_envelopes.get(&tid) {
                    let mut used = BTreeSet::new();
                    used.insert("Unknown".to_owned());
                    let mut variants = Vec::with_capacity(env.entries.len());
                    for (idx, e) in env.entries.iter().enumerate() {
                        let concrete = resolve_alias(tables, e.target_tid);
                        let base = reg
                            .type_names
                            .get(&concrete)
                            .cloned()
                            .or_else(|| {
                                tables
                                    .debug
                                    .and_then(|d| d.type_name(e.target_tid))
                                    .map(to_pascal_case)
                            })
                            .or_else(|| {
                                e.key_name
                                    .as_deref()
                                    .map(|kn| to_pascal_case(strip_ie_id_prefix(kn)))
                            })
                            .unwrap_or_else(|| format!("Proc{}", e.id));
                        variants.push(make_unique(&base, &mut used, idx));
                    }
                    reg.flat_pdu_variants.insert(tid, variants);
                    continue;
                }
            }

            let Some(desc) = tables.aper_type(tid) else {
                continue;
            };
            match desc.type_kind() {
                Some(TypeKind::Sequence | TypeKind::Set) => {
                    let start = desc.payload_start as usize;
                    let total = usize::from(desc.payload_count) + usize::from(desc.ext_count);
                    let mut used = BTreeSet::new();
                    let mut fields = Vec::with_capacity(total);
                    for offset in 0..total {
                        let mid = vasn_ir::MemberId::new((start + offset) as u32);
                        let raw = tables.debug.and_then(|d| d.member_name(mid));
                        let base = match raw {
                            Some(n) => to_snake_case(n),
                            None => format!("field_{offset}"),
                        };
                        let name = make_unique(&base, &mut used, offset);
                        fields.push(name);
                    }
                    reg.field_names.insert(tid, fields);
                }
                Some(TypeKind::Choice) => {
                    let start = desc.payload_start as usize;
                    let total = usize::from(desc.payload_count) + usize::from(desc.ext_count);
                    let mut used = BTreeSet::new();
                    if desc.is_extensible() {
                        used.insert("UnknownExt".to_owned());
                    }
                    let mut variants = Vec::with_capacity(total);
                    for offset in 0..total {
                        let mid = vasn_ir::MemberId::new((start + offset) as u32);
                        let raw = tables.debug.and_then(|d| d.member_name(mid));
                        let base = match raw {
                            Some(n) => to_pascal_case(n),
                            None => format!("Alt{offset}"),
                        };
                        let name = make_unique(&base, &mut used, offset);
                        variants.push(name);
                    }
                    reg.choice_variants.insert(tid, variants);
                }
                Some(TypeKind::Enumerated) => {
                    let start = desc.payload_start as usize;
                    let total = usize::from(desc.payload_count) + usize::from(desc.ext_count);
                    let mut used = BTreeSet::new();
                    if desc.is_extensible() {
                        used.insert("UnknownExt".to_owned());
                    }
                    let mut variants = Vec::with_capacity(total);
                    for offset in 0..total {
                        let raw = tables.debug.and_then(|d| d.enum_name(start + offset));
                        let base = match raw {
                            Some(n) => to_pascal_case(n),
                            None => format!("Item{offset}"),
                        };
                        let name = make_unique(&base, &mut used, offset);
                        variants.push(name);
                    }
                    reg.enum_variants.insert(tid, variants);
                }
                Some(TypeKind::OpenType) => {
                    if let Some(sid) = open_type_ioc_set(tables, tid) {
                        let entries = ioc_entries(tables, sid);
                        let mut used = BTreeSet::new();
                        if tables
                            .ioc
                            .set(sid)
                            .is_some_and(vasn_ir::IocSetEntry::is_extensible)
                        {
                            used.insert("Unknown".to_owned());
                        }
                        let mut variants = Vec::with_capacity(entries.len());
                        for (key, target_tid) in entries {
                            let concrete = resolve_alias(tables, target_tid);
                            let base = reg
                                .type_names
                                .get(&concrete)
                                .cloned()
                                .or_else(|| {
                                    tables
                                        .debug
                                        .and_then(|d| d.type_name(target_tid))
                                        .map(to_pascal_case)
                                })
                                .unwrap_or_else(|| format!("Id{}", key.unsigned_abs()));
                            let name = if used.insert(base.clone()) {
                                base
                            } else {
                                let suffix = if key < 0 {
                                    format!("Neg{}", key.unsigned_abs())
                                } else {
                                    format!("{key}")
                                };
                                let mut cand = format!("{base}Id{suffix}");
                                let mut n = 1usize;
                                while !used.insert(cand.clone()) {
                                    cand = format!("{base}Id{suffix}_{n}");
                                    n += 1;
                                }
                                cand
                            };
                            variants.push((key, target_tid, name));
                        }
                        reg.open_type_variants.insert(tid, variants);
                    }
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
