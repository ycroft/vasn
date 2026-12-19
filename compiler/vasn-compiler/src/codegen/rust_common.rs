//! Shared Rust identifier mangling, zero-`Vec` type representation mapping (`AGENTS.md §4.1`),
//! struct/enum definition emission, and compacted `.rodata` `IrTables` serialization.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use vasn_ir::{
    AperRegime, ExtGroupFlags, IR_SCHEMA_VERSION, IrTables, MemberEntry, NO_EXT_GROUP, NO_PAYLOAD,
    StorageRepr, TypeFlags, TypeId, TypeKind, UnrollTier, UperRegime, WideRangeId,
};

use crate::codegen::planner::{
    BoxEdge, CodegenPlan, CompactedIr, ioc_entries, is_inline_bit_string, is_inline_octet_string,
    open_type_ioc_set, resolve_alias, seq_member_open_type_key,
};
use crate::codegen::profile::{CodegenRule, CodegenStats};

/// Tightest Rust integer scalar type selected for an ASN.1 `INTEGER`.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum IntScalar {
    /// Unsigned 8-bit integer (`0..=255`).
    U8,
    /// Unsigned 16-bit integer (`0..=65535`).
    U16,
    /// Unsigned 32-bit integer (`0..=u32::MAX`).
    U32,
    /// Unsigned 64-bit integer (`0..=u64::MAX`).
    U64,
    /// Signed 8-bit integer (`-128..=127`).
    I8,
    /// Signed 16-bit integer (`i16::MIN..=i16::MAX`).
    I16,
    /// Signed 32-bit integer (`i32::MIN..=i32::MAX`).
    I32,
    /// Signed 64-bit integer (`i64::MIN..=i64::MAX`).
    I64,
    /// Signed 128-bit integer (`i128::MIN..=i128::MAX`).
    I128,
}

impl IntScalar {
    /// Returns the Rust primitive type name.
    #[inline]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::U8 => "u8",
            Self::U16 => "u16",
            Self::U32 => "u32",
            Self::U64 => "u64",
            Self::I8 => "i8",
            Self::I16 => "i16",
            Self::I32 => "i32",
            Self::I64 => "i64",
            Self::I128 => "i128",
        }
    }

    /// Returns `true` if this is a signed integer type.
    #[inline]
    pub const fn is_signed(self) -> bool {
        matches!(
            self,
            Self::I8 | Self::I16 | Self::I32 | Self::I64 | Self::I128
        )
    }
}

/// Returns the tightest Rust unsigned scalar for an inline fixed `BIT STRING (SIZE(k))` (`k <= 128`).
#[inline]
pub const fn bit_string_scalar(bit_len: u32) -> &'static str {
    if bit_len <= 8 {
        "u8"
    } else if bit_len <= 16 {
        "u16"
    } else if bit_len <= 32 {
        "u32"
    } else if bit_len <= 64 {
        "u64"
    } else {
        "u128"
    }
}

/// Returns inclusive `(lb, ub)` for a constrained `INTEGER` descriptor, if both bounds are finite.
pub fn int_constrained_bounds(tables: &IrTables<'_>, tid: TypeId) -> Option<(i128, i128)> {
    let concrete = resolve_alias(tables, tid);
    let desc = tables.aper_type(concrete)?;
    if desc.type_kind() != Some(TypeKind::Integer) {
        return None;
    }
    match desc.regime()? {
        AperRegime::ZeroBits => {
            if desc.payload_start != NO_PAYLOAD {
                let wr = tables.wide_range(WideRangeId::new(desc.payload_start))?;
                Some((wr.lb, wr.ub))
            } else {
                let lb = desc.lb_or_aux as i128;
                Some((lb, lb))
            }
        }
        AperRegime::ConstrainedBitField
        | AperRegime::OneOctetAligned
        | AperRegime::TwoOctetAligned
        | AperRegime::IndefiniteAligned => {
            if desc.payload_start != NO_PAYLOAD {
                let wr = tables.wide_range(WideRangeId::new(desc.payload_start))?;
                Some((wr.lb, wr.ub))
            } else if desc.range_or_ub > 0 && desc.range_or_ub != u32::MAX {
                let lb = desc.lb_or_aux as i128;
                let ub = lb + (desc.range_or_ub as i128) - 1;
                Some((lb, ub))
            } else {
                None
            }
        }
        _ => None,
    }
}

/// Selects the tightest Rust scalar (`u8`..`u64`, `i8`..`i128`) for an ASN.1 `INTEGER`.
pub fn int_scalar_for(tables: &IrTables<'_>, tid: TypeId) -> IntScalar {
    let concrete = resolve_alias(tables, tid);
    let Some(desc) = tables.aper_type(concrete) else {
        return IntScalar::I64;
    };
    if desc.is_extensible() {
        // Extension values are unconstrained signed 2's-complement (X.691 §13.1).
        if desc.payload_start != NO_PAYLOAD {
            if let Some(wr) = tables.wide_range(WideRangeId::new(desc.payload_start)) {
                if wr.lb < i64::MIN as i128 || wr.ub > i64::MAX as i128 {
                    return IntScalar::I128;
                }
            }
        }
        return IntScalar::I64;
    }

    match desc.regime() {
        Some(
            AperRegime::ZeroBits
            | AperRegime::ConstrainedBitField
            | AperRegime::OneOctetAligned
            | AperRegime::TwoOctetAligned
            | AperRegime::IndefiniteAligned,
        ) => {
            if let Some((lb, ub)) = int_constrained_bounds(tables, concrete) {
                if lb >= 0 {
                    if ub <= u8::MAX as i128 {
                        IntScalar::U8
                    } else if ub <= u16::MAX as i128 {
                        IntScalar::U16
                    } else if ub <= u32::MAX as i128 {
                        IntScalar::U32
                    } else if ub <= u64::MAX as i128 {
                        IntScalar::U64
                    } else {
                        IntScalar::I128
                    }
                } else if lb >= i8::MIN as i128 && ub <= i8::MAX as i128 {
                    IntScalar::I8
                } else if lb >= i16::MIN as i128 && ub <= i16::MAX as i128 {
                    IntScalar::I16
                } else if lb >= i32::MIN as i128 && ub <= i32::MAX as i128 {
                    IntScalar::I32
                } else if lb >= i64::MIN as i128 && ub <= i64::MAX as i128 {
                    IntScalar::I64
                } else {
                    IntScalar::I128
                }
            } else {
                IntScalar::I64
            }
        }
        Some(AperRegime::SemiConstrained) => {
            if desc.payload_start != NO_PAYLOAD {
                IntScalar::I128
            } else {
                IntScalar::I64
            }
        }
        Some(AperRegime::NormallySmall) => IntScalar::U64,
        _ => IntScalar::I64,
    }
}

/// Extracts `(lb, ub, extensible)` size bounds from a descriptor.
pub fn size_bounds_of(tables: &IrTables<'_>, tid: TypeId) -> (u32, Option<u32>, bool) {
    let concrete = resolve_alias(tables, tid);
    let Some(desc) = tables.aper_type(concrete) else {
        return (0, None, false);
    };
    let has_size = TypeFlags::has(desc.flags, TypeFlags::HAS_SIZE_CONSTRAINT);
    let ext = desc.is_extensible();
    if !has_size {
        return (0, None, ext);
    }
    let lb = u32::try_from(desc.lb_or_aux).unwrap_or(0);
    let ub = if desc.range_or_ub == u32::MAX {
        None
    } else {
        Some(desc.range_or_ub)
    };
    (lb, ub, ext)
}

/// Partitioned extension addition item in a `SEQUENCE`/`SET` (`X.691 §19.6–§19.9`).
#[derive(Clone, Debug)]
pub enum SeqExtItem {
    /// Standalone extension addition component (1 bitmap bit, 1 Open Type).
    Standalone {
        /// Member offset inside the enclosing `SEQUENCE`/`SET`.
        member_offset: usize,
    },
    /// `ExtensionAdditionGroup` `[[ ... ]]` (1 bitmap bit, 1 Open Type wrapping an inner SEQUENCE).
    Group {
        /// Member offsets of all components belonging to this group.
        member_offsets: Vec<usize>,
        /// Number of `OPTIONAL`/`DEFAULT` members inside this group (inner preamble bit width).
        preamble_bits: u16,
        /// `true` if every member in this group is `OPTIONAL`/`DEFAULT` (X.691 §19.9 all-absent rule).
        all_optional: bool,
    },
}

/// Partitions `members[root_count .. root_count + ext_count]` of a `SEQUENCE`/`SET` into
/// standalone extension items and `[[ ... ]]` extension addition groups.
pub fn partition_seq_extensions(tables: &IrTables<'_>, seq_tid: TypeId) -> Vec<SeqExtItem> {
    let Some(desc) = tables.aper_type(seq_tid) else {
        return Vec::new();
    };
    let start = desc.payload_start as usize;
    let root_cnt = usize::from(desc.payload_count);
    let ext_cnt = usize::from(desc.ext_count);
    if ext_cnt == 0 {
        return Vec::new();
    }
    let mut items = Vec::new();
    let mut i = 0usize;
    while i < ext_cnt {
        let member_offset = root_cnt + i;
        let m = tables.members[start + member_offset];
        if m.ext_group_idx != NO_EXT_GROUP {
            let g_idx = m.ext_group_idx;
            let mut offsets = vec![member_offset];
            i += 1;
            while i < ext_cnt && tables.members[start + root_cnt + i].ext_group_idx == g_idx {
                offsets.push(root_cnt + i);
                i += 1;
            }
            let (preamble_bits, all_optional) = tables
                .ext_groups
                .get(usize::from(g_idx))
                .map_or((0, false), |g| {
                    (
                        g.preamble_bits,
                        ExtGroupFlags::has(g.flags, ExtGroupFlags::ALL_OPTIONAL),
                    )
                });
            items.push(SeqExtItem::Group {
                member_offsets: offsets,
                preamble_bits,
                all_optional,
            });
        } else {
            items.push(SeqExtItem::Standalone { member_offset });
            i += 1;
        }
    }
    items
}

// ---------------------------------------------------------------------------
// Deterministic, Collision-Free Rust Identifier Mangling
// ---------------------------------------------------------------------------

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
    "AperTableSchema",
    "UperTableSchema",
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
    /// `Enumerated`, non-empty `OpenType`) and named `pub type` aliases.
    pub type_names: BTreeMap<TypeId, String>,
    /// Snake-case Rust field names for each `Sequence`/`Set` (indexed by `member_offset`).
    pub field_names: BTreeMap<TypeId, Vec<String>>,
    /// PascalCase variant names for each `Choice` (indexed by `member_offset`).
    pub choice_variants: BTreeMap<TypeId, Vec<String>>,
    /// PascalCase variant names for each `Enumerated` (indexed by `enum_offset`).
    pub enum_variants: BTreeMap<TypeId, Vec<String>>,
    /// PascalCase variant names for each non-empty `OpenType` (parallel to `ioc_entries`).
    pub open_type_variants: BTreeMap<TypeId, Vec<(i64, TypeId, String)>>,
    /// Top-level `pub type` aliases to emit (`Alias` or named primitive / `SequenceOf`).
    pub type_aliases: Vec<TypeId>,
}

/// Returns `true` if `tid` emits a nominal `pub struct` or `pub enum` definition.
pub fn is_nominal_type(tables: &IrTables<'_>, tid: TypeId) -> bool {
    let Some(desc) = tables.aper_type(tid) else {
        return false;
    };
    match desc.type_kind() {
        Some(
            TypeKind::Sequence | TypeKind::Set | TypeKind::Choice | TypeKind::Enumerated,
        ) => true,
        Some(TypeKind::OpenType) => open_type_ioc_set(tables, tid).is_some(),
        _ => false,
    }
}

impl NameRegistry {
    /// Builds deterministic, collision-free Rust names for all reachable types in `plan`.
    pub fn build(tables: &IrTables<'_>, plan: &CodegenPlan) -> Self {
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

        for &tid in &plan.reachable {
            let raw_name = tables.debug.and_then(|d| d.type_name(tid));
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
                let base = match raw_name {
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
            if target != tid && is_nominal_type(tables, target) {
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
        for &tid in &plan.reachable {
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

/// Formats the Rust type expression for any `TypeId` (following aliases) with the chosen lifetime
/// (`"'a"` for struct/enum definitions and functions, `"'static"` for `static` layout assertions).
pub fn rust_type_expr(
    tables: &IrTables<'_>,
    plan: &CodegenPlan,
    names: &NameRegistry,
    raw_tid: TypeId,
    boxed: bool,
    lt: &str,
) -> String {
    let tid = resolve_alias(tables, raw_tid);
    let inner = rust_unboxed_type_expr(tables, plan, names, tid, lt);
    if boxed {
        format!("&{lt} {inner}")
    } else {
        inner
    }
}

fn rust_unboxed_type_expr(
    tables: &IrTables<'_>,
    plan: &CodegenPlan,
    names: &NameRegistry,
    tid: TypeId,
    lt: &str,
) -> String {
    let Some(desc) = tables.aper_type(tid) else {
        return "()".to_owned();
    };
    let Some(kind) = desc.type_kind() else {
        return "()".to_owned();
    };
    match kind {
        TypeKind::Boolean => "bool".to_owned(),
        TypeKind::Null => "()".to_owned(),
        TypeKind::Integer => int_scalar_for(tables, tid).as_str().to_owned(),
        TypeKind::Enumerated => names.type_name(tid).to_owned(),
        TypeKind::BitString => {
            if let Some(bits) = is_inline_bit_string(tables, tid) {
                bit_string_scalar(bits).to_owned()
            } else {
                format!("BitSlice<{lt}>")
            }
        }
        TypeKind::OctetString => {
            if let Some(n) = is_inline_octet_string(tables, tid) {
                format!("[u8; {n}]")
            } else {
                format!("&{lt} [u8]")
            }
        }
        TypeKind::NumericString
        | TypeKind::PrintableString
        | TypeKind::VisibleString
        | TypeKind::IA5String
        | TypeKind::BmpString
        | TypeKind::UniversalString
        | TypeKind::Utf8String
        | TypeKind::OtherString => format!("&{lt} str"),
        TypeKind::ObjectIdentifier
        | TypeKind::RelativeOid
        | TypeKind::Real
        | TypeKind::External => format!("&{lt} [u8]"),
        TypeKind::Sequence | TypeKind::Set | TypeKind::Choice => {
            let name = names.type_name(tid);
            if plan.has_lifetime(tid) {
                format!("{name}<{lt}>")
            } else {
                name.to_owned()
            }
        }
        TypeKind::OpenType => {
            if open_type_ioc_set(tables, tid).is_some() {
                let name = names.type_name(tid);
                if plan.has_lifetime(tid) {
                    format!("{name}<{lt}>")
                } else {
                    name.to_owned()
                }
            } else {
                format!("&{lt} [u8]")
            }
        }
        TypeKind::SequenceOf | TypeKind::SetOf => {
            let elem_tid = TypeId::new(desc.payload_start);
            let elem_boxed = plan.is_boxed(tid, BoxEdge::SeqOfElem);
            let elem_ty = rust_type_expr(tables, plan, names, elem_tid, elem_boxed, lt);
            if desc.storage() == Some(StorageRepr::StaticCapVec) && desc.static_cap > 0 {
                format!("FixedVec<{elem_ty}, {}>", desc.static_cap)
            } else {
                format!("&{lt} [{elem_ty}]")
            }
        }
        TypeKind::Alias => {
            let next = TypeId::new(desc.payload_start);
            if next == tid {
                "()".to_owned()
            } else {
                rust_unboxed_type_expr(tables, plan, names, next, lt)
            }
        }
    }
}

/// Computes `CodegenStats` from `tables`, `plan`, and `names`.
pub fn compute_stats(
    tables: &IrTables<'_>,
    plan: &CodegenPlan,
    names: &NameRegistry,
) -> CodegenStats {
    let mut stats = CodegenStats::default();
    for &tid in &plan.reachable {
        if !is_nominal_type(tables, tid) {
            continue;
        }
        stats.emitted_types += 1;
        match plan.tier_of(tid) {
            UnrollTier::Table => stats.table_count += 1,
            UnrollTier::Unrolled => {
                stats.unrolled_count += 1;
                if plan.is_simd_unrolled(tid) {
                    stats.simd_unrolled_count += 1;
                }
                if plan.is_hot(tid) {
                    stats.hot_unrolled_count += 1;
                }
            }
        }
        if let Some(desc) = tables.aper_type(tid) {
            match desc.type_kind() {
                Some(TypeKind::Sequence | TypeKind::Set) => stats.emitted_structs += 1,
                Some(TypeKind::Choice) => stats.emitted_choices += 1,
                _ => {}
            }
        }
    }
    stats.emitted_types += names.type_aliases.len();
    stats
}

/// Returns `true` if `tid` (`SEQUENCE`/`SET`/`CHOICE`) should outline its extension branch into
/// a `#[cold] #[inline(never)]` helper.
///
/// Enabled when `tid` is `HOT`:
/// - Under blanket `force_tier = unrolled` (`plan.forced_unrolled == true`), always returns `true`
///   so root-path hot code keeps cold extension branches out-of-line (matching legacy Tier 2).
/// - Under normal hybrid planning (`plan.forced_unrolled == false`), returns `false` if any
///   extension member/alternative itself has `HOT` or `SIMD` unrolling (preserving explicit
///   hot/SIMD extension branches from being forced `#[cold]`).
pub fn should_outline_extensions(
    tables: &IrTables<'_>,
    plan: &CodegenPlan,
    tid: TypeId,
) -> bool {
    if !plan.is_hot(tid) {
        return false;
    }
    if plan.forced_unrolled {
        return true;
    }
    let Some(desc) = tables.aper_type(tid) else {
        return false;
    };
    let start = desc.payload_start as usize;
    let root_cnt = usize::from(desc.payload_count);
    let ext_cnt = usize::from(desc.ext_count);
    if let Some(ext_members) = tables.members.get(start + root_cnt..start + root_cnt + ext_cnt) {
        for m in ext_members {
            let child = resolve_alias(tables, m.type_id);
            if plan.is_hot(child) || plan.is_simd_unrolled(child) {
                return false;
            }
        }
    }
    true
}

/// Emits the zero-`Vec` arena slice decoding helper `__vasn_decode_slice` (allows nested
/// element decoders to allocate from the same `BumpArena` without double-borrowing `arena`).
pub fn emit_arena_slice_helper(out: &mut String) {
    let _ = writeln!(out, "#[allow(dead_code)]");
    let _ = writeln!(out, "#[inline]");
    let _ = writeln!(
        out,
        "fn __vasn_decode_slice<'a, T, F>(arena: &mut BumpArena<'a>, len: usize, mut decode_item: F) -> Result<&'a [T], CodecError>"
    );
    let _ = writeln!(out, "where");
    let _ = writeln!(
        out,
        "    F: FnMut(&mut BumpArena<'a>) -> Result<T, CodecError>,"
    );
    let _ = writeln!(out, "{{");
    let _ = writeln!(out, "    if len == 0 {{");
    let _ = writeln!(out, "        return Ok(&[]);");
    let _ = writeln!(out, "    }}");
    let _ = writeln!(out, "    let elem_size = core::mem::size_of::<T>();");
    let _ = writeln!(
        out,
        "    let total_size = len.checked_mul(elem_size).ok_or(CodecError::ArenaOom)?;"
    );
    let _ = writeln!(out, "    let align = core::mem::align_of::<T>();");
    let _ = writeln!(out, "    let raw = arena.alloc_raw(total_size, align)?.cast::<T>();");
    let _ = writeln!(out, "    for i in 0..len {{");
    let _ = writeln!(out, "        match decode_item(arena) {{");
    let _ = writeln!(out, "            Ok(v) => {{");
    let _ = writeln!(
        out,
        "                // SAFETY: `alloc_raw` reserved `len` aligned slots for `T` strictly before subsequent `decode_item` bumps."
    );
    let _ = writeln!(out, "                unsafe {{ raw.add(i).write(v); }}");
    let _ = writeln!(out, "            }}");
    let _ = writeln!(out, "            Err(e) => {{");
    let _ = writeln!(
        out,
        "                // SAFETY: Elements `0..i` were initialized above; drop them before returning `Err`."
    );
    let _ = writeln!(
        out,
        "                unsafe {{ for j in 0..i {{ core::ptr::drop_in_place(raw.add(j)); }} }}"
    );
    let _ = writeln!(out, "                return Err(e);");
    let _ = writeln!(out, "            }}");
    let _ = writeln!(out, "        }}");
    let _ = writeln!(out, "    }}");
    let _ = writeln!(
        out,
        "    // SAFETY: All `len` elements at `raw` are initialized and valid for lifetime `'a`."
    );
    let _ = writeln!(out, "    Ok(unsafe {{ core::slice::from_raw_parts(raw, len) }})");
    let _ = writeln!(out, "}}\n");
}

/// Emits all Rust type definitions (`struct`, `enum`, `type` alias) for `plan`.
pub fn emit_type_definitions(
    out: &mut String,
    tables: &IrTables<'_>,
    plan: &CodegenPlan,
    names: &NameRegistry,
) {
    // 1. Named type aliases (e.g. `pub type PlmnIdentity = [u8; 3];`, `pub type MiniMeasurementBatch<'a> = &'a [u16];`).
    for &tid in &names.type_aliases {
        let alias_name = names.type_name(tid);
        let rhs = rust_type_expr(tables, plan, names, tid, false, "'a");
        if plan.has_lifetime(tid) {
            let _ = writeln!(out, "pub type {alias_name}<'a> = {rhs};");
        } else {
            let _ = writeln!(out, "pub type {alias_name} = {rhs};");
        }
    }
    if !names.type_aliases.is_empty() {
        out.push('\n');
    }

    // 2. Nominal structs and enums.
    for &tid in &plan.reachable {
        let Some(desc) = tables.aper_type(tid) else {
            continue;
        };
        let Some(kind) = desc.type_kind() else {
            continue;
        };
        match kind {
            TypeKind::Enumerated => emit_enum_def(out, tables, names, tid),
            TypeKind::Sequence | TypeKind::Set => emit_struct_def(out, tables, plan, names, tid),
            TypeKind::Choice => emit_choice_def(out, tables, plan, names, tid),
            TypeKind::OpenType if open_type_ioc_set(tables, tid).is_some() => {
                emit_open_type_enum_def(out, tables, plan, names, tid);
            }
            _ => {}
        }
    }
}

fn emit_enum_def(out: &mut String, tables: &IrTables<'_>, names: &NameRegistry, tid: TypeId) {
    let desc = tables.aper_types[tid.index()];
    let name = names.type_name(tid);
    let variants = &names.enum_variants[&tid];
    let start = desc.payload_start as usize;
    let root_cnt = usize::from(desc.payload_count);
    let ext_cnt = usize::from(desc.ext_count);
    let extensible = desc.is_extensible();

    if !extensible {
        let _ = writeln!(out, "#[repr(u32)]");
    }
    let _ = writeln!(out, "#[derive(Copy, Clone, Debug, PartialEq, Eq)]");
    let _ = writeln!(out, "pub enum {name} {{");
    for (i, vname) in variants.iter().take(root_cnt).enumerate() {
        if !extensible {
            let _ = writeln!(out, "    {vname} = {i},");
        } else {
            let _ = writeln!(out, "    {vname},");
        }
    }
    for (e, vname) in variants.iter().skip(root_cnt).take(ext_cnt).enumerate() {
        let _ = writeln!(out, "    // extension index {e}");
        let _ = writeln!(out, "    {vname},");
    }
    if extensible {
        let _ = writeln!(out, "    UnknownExt(u32),");
    }
    let _ = writeln!(out, "}}");

    // Emit `asn_value` helper (useful when an ENUMERATED acts as an IOC key or for inspection).
    let _ = writeln!(out, "impl {name} {{");
    let _ = writeln!(out, "    #[inline]");
    let _ = writeln!(out, "    pub const fn asn_value(self) -> i64 {{");
    let _ = writeln!(out, "        match self {{");
    for (i, vname) in variants.iter().take(root_cnt + ext_cnt).enumerate() {
        let val = tables.enum_values[start + i].value;
        let _ = writeln!(out, "            Self::{vname} => {val},");
    }
    if extensible {
        let _ = writeln!(out, "            Self::UnknownExt(idx) => idx as i64,");
    }
    let _ = writeln!(out, "        }}");
    let _ = writeln!(out, "    }}");
    let _ = writeln!(out, "}}\n");
}

fn emit_struct_def(
    out: &mut String,
    tables: &IrTables<'_>,
    plan: &CodegenPlan,
    names: &NameRegistry,
    tid: TypeId,
) {
    let desc = tables.aper_types[tid.index()];
    let name = names.type_name(tid);
    let tier = plan.tier_of(tid);
    let is_table = tier == UnrollTier::Table;
    let lt_decl = if plan.has_lifetime(tid) { "<'a>" } else { "" };

    if is_table {
        let _ = writeln!(out, "#[repr(C)]");
    }
    let _ = writeln!(out, "#[derive(Clone, Debug, PartialEq, Eq)]");
    let _ = writeln!(out, "pub struct {name}{lt_decl} {{");

    let start = desc.payload_start as usize;
    let total = usize::from(desc.payload_count) + usize::from(desc.ext_count);
    let field_names = &names.field_names[&tid];

    for (offset, fname) in field_names.iter().enumerate().take(total) {
        let m = tables.members[start + offset];
        let boxed = plan.is_boxed(tid, BoxEdge::Member(offset));
        let base_ty = rust_type_expr(tables, plan, names, m.type_id, boxed, "'a");
        let is_opt = m.has_preamble_bit() || m.is_extension();
        let full_ty = if is_opt {
            if is_table {
                format!("AsnOpt<{base_ty}>")
            } else {
                format!("Option<{base_ty}>")
            }
        } else {
            base_ty
        };
        let _ = writeln!(out, "    pub {fname}: {full_ty},");
    }
    let _ = writeln!(out, "}}\n");
}

fn emit_choice_def(
    out: &mut String,
    tables: &IrTables<'_>,
    plan: &CodegenPlan,
    names: &NameRegistry,
    tid: TypeId,
) {
    let desc = tables.aper_types[tid.index()];
    let name = names.type_name(tid);
    let lt_decl = if plan.has_lifetime(tid) { "<'a>" } else { "" };
    let start = desc.payload_start as usize;
    let total = usize::from(desc.payload_count) + usize::from(desc.ext_count);
    let variants = &names.choice_variants[&tid];

    let _ = writeln!(out, "#[derive(Clone, Debug, PartialEq, Eq)]");
    let _ = writeln!(out, "pub enum {name}{lt_decl} {{");
    for (offset, vname) in variants.iter().enumerate().take(total) {
        let m = tables.members[start + offset];
        let boxed = plan.is_boxed(tid, BoxEdge::Member(offset));
        let payload_ty = rust_type_expr(tables, plan, names, m.type_id, boxed, "'a");
        if payload_ty == "()" {
            let _ = writeln!(out, "    {vname},");
        } else {
            let _ = writeln!(out, "    {vname}({payload_ty}),");
        }
    }
    if desc.is_extensible() {
        let _ = writeln!(out, "    UnknownExt {{ index: u64, raw: &'a [u8] }},");
    }
    let _ = writeln!(out, "}}\n");
}

fn emit_open_type_enum_def(
    out: &mut String,
    tables: &IrTables<'_>,
    plan: &CodegenPlan,
    names: &NameRegistry,
    tid: TypeId,
) {
    let Some(sid) = open_type_ioc_set(tables, tid) else {
        return;
    };
    let name = names.type_name(tid);
    let lt_decl = if plan.has_lifetime(tid) { "<'a>" } else { "" };
    let variants = &names.open_type_variants[&tid];
    let extensible = tables
        .ioc
        .set(sid)
        .is_some_and(vasn_ir::IocSetEntry::is_extensible);

    let _ = writeln!(out, "#[derive(Clone, Debug, PartialEq, Eq)]");
    let _ = writeln!(out, "pub enum {name}{lt_decl} {{");
    for &(key, target_tid, ref vname) in variants {
        let boxed = plan.is_boxed(tid, BoxEdge::IocKey(key));
        let payload_ty = rust_type_expr(tables, plan, names, target_tid, boxed, "'a");
        if payload_ty == "()" {
            let _ = writeln!(out, "    {vname},");
        } else {
            let _ = writeln!(out, "    {vname}({payload_ty}),");
        }
    }
    if extensible {
        let _ = writeln!(out, "    Unknown {{ key: i64, raw: &'a [u8] }},");
    }
    let _ = writeln!(out, "}}\n");
}

// ---------------------------------------------------------------------------
// Compacted Static `.rodata` `IrTables` Emission
// ---------------------------------------------------------------------------

/// Emits static `.rodata` slices and `pub static SCHEMA_IR: IrTables<'static>` containing ONLY
/// the active rule's reachable types and referenced auxiliary tables.
///
/// When `emit_interpreter_tables` is `false` (no Tier 0 table-driven structs exist), interpreter-only
/// tables (`IR_APER_TYPES`, `IR_UPER_TYPES`, `IR_MEMBERS`, `IR_EXT_GROUPS`, `IR_ENUM_VALUES`,
/// `IR_WIDE_RANGES`, `IR_ROOT_TYPES`) are omitted (`&[]` in `SCHEMA_IR`), keeping only referenced
/// `IR_IOC_*` and custom alphabet tables.
pub fn emit_compact_ir_tables(
    out: &mut String,
    rule: CodegenRule,
    compact: &CompactedIr,
    emit_interpreter_tables: bool,
) {
    let _ = writeln!(
        out,
        "// ==========================================================================="
    );
    let _ = writeln!(
        out,
        "// Compacted Static .rodata vasn-ir Tables ({})",
        match rule {
            CodegenRule::Aper => "APER-only",
            CodegenRule::Uper => "UPER-only",
        }
    );
    let _ = writeln!(
        out,
        "// ===========================================================================\n"
    );

    let aper_ref = if emit_interpreter_tables && !compact.aper_types.is_empty() {
        let _ = writeln!(
            out,
            "static IR_APER_TYPES: [vasn_ir::AperTypeDesc; {}] = [",
            compact.aper_types.len()
        );
        for d in &compact.aper_types {
            let _ = writeln!(
                out,
                "    vasn_ir::AperTypeDesc {{ lb_or_aux: {}, payload_start: {}, range_or_ub: {}, fixed_bit_width: {}, static_cap: {}, payload_count: {}, ext_count: {}, kind: {}, flags: {}, aper_regime: {}, bit_width: {}, unroll_tier: {}, simd_op_hint: {}, storage_repr: {}, preamble_bits: {} }},",
                d.lb_or_aux,
                d.payload_start,
                d.range_or_ub,
                d.fixed_bit_width,
                d.static_cap,
                d.payload_count,
                d.ext_count,
                d.kind,
                d.flags,
                d.aper_regime,
                d.bit_width,
                d.unroll_tier,
                d.simd_op_hint,
                d.storage_repr,
                d.preamble_bits,
            );
        }
        let _ = writeln!(out, "];\n");
        "&IR_APER_TYPES"
    } else {
        "&[]"
    };

    let uper_ref = if emit_interpreter_tables && !compact.uper_types.is_empty() {
        let _ = writeln!(
            out,
            "static IR_UPER_TYPES: [vasn_ir::UperTypeDesc; {}] = [",
            compact.uper_types.len()
        );
        for d in &compact.uper_types {
            let _ = writeln!(
                out,
                "    vasn_ir::UperTypeDesc {{ lb_or_aux: {}, payload_start: {}, range_or_ub: {}, fixed_bit_width: {}, static_cap: {}, payload_count: {}, ext_count: {}, kind: {}, flags: {}, uper_regime: {}, bit_width: {}, unroll_tier: {}, simd_op_hint: {}, storage_repr: {}, preamble_bits: {} }},",
                d.lb_or_aux,
                d.payload_start,
                d.range_or_ub,
                d.fixed_bit_width,
                d.static_cap,
                d.payload_count,
                d.ext_count,
                d.kind,
                d.flags,
                d.uper_regime,
                d.bit_width,
                d.unroll_tier,
                d.simd_op_hint,
                d.storage_repr,
                d.preamble_bits,
            );
        }
        let _ = writeln!(out, "];\n");
        "&IR_UPER_TYPES"
    } else {
        "&[]"
    };

    let members_ref = if emit_interpreter_tables && !compact.members.is_empty() {
        let _ = writeln!(
            out,
            "static IR_MEMBERS: [vasn_ir::MemberEntry; {}] = [",
            compact.members.len()
        );
        for m in &compact.members {
            let _ = writeln!(
                out,
                "    vasn_ir::MemberEntry {{ type_id: vasn_ir::TypeId::new({}), default_or_ioc: {}, tag_canonical: {}, flags: {}, ext_group_idx: {} }},",
                m.type_id.as_u32(),
                m.default_or_ioc,
                m.tag_canonical,
                m.flags,
                m.ext_group_idx,
            );
        }
        let _ = writeln!(out, "];\n");
        "&IR_MEMBERS"
    } else {
        "&[]"
    };

    let ext_groups_ref = if emit_interpreter_tables && !compact.ext_groups.is_empty() {
        let _ = writeln!(
            out,
            "static IR_EXT_GROUPS: [vasn_ir::ExtGroupEntry; {}] = [",
            compact.ext_groups.len()
        );
        for g in &compact.ext_groups {
            let _ = writeln!(
                out,
                "    vasn_ir::ExtGroupEntry {{ member_start: {}, member_count: {}, version: {}, preamble_bits: {}, flags: {}, _pad: 0 }},",
                g.member_start, g.member_count, g.version, g.preamble_bits, g.flags,
            );
        }
        let _ = writeln!(out, "];\n");
        "&IR_EXT_GROUPS"
    } else {
        "&[]"
    };

    let enum_ref = if emit_interpreter_tables && !compact.enum_values.is_empty() {
        let _ = writeln!(
            out,
            "static IR_ENUM_VALUES: [vasn_ir::EnumValueEntry; {}] = [",
            compact.enum_values.len()
        );
        for e in &compact.enum_values {
            let _ = writeln!(
                out,
                "    vasn_ir::EnumValueEntry {{ value: {}, wire_index: {}, is_extension: {}, _pad: [0; 3] }},",
                e.value, e.wire_index, e.is_extension,
            );
        }
        let _ = writeln!(out, "];\n");
        "&IR_ENUM_VALUES"
    } else {
        "&[]"
    };

    let wide_ref = if emit_interpreter_tables && !compact.wide_ranges.is_empty() {
        let _ = writeln!(
            out,
            "static IR_WIDE_RANGES: [vasn_ir::WideRangeEntry; {}] = [",
            compact.wide_ranges.len()
        );
        for w in &compact.wide_ranges {
            let _ = writeln!(
                out,
                "    vasn_ir::WideRangeEntry {{ lb: {}, ub: {} }},",
                w.lb, w.ub,
            );
        }
        let _ = writeln!(out, "];\n");
        "&IR_WIDE_RANGES"
    } else {
        "&[]"
    };

    let alpha_ref = if !compact.alphabets.is_empty() {
        let _ = writeln!(
            out,
            "static IR_ALPHABETS: [vasn_ir::AlphabetEntry; {}] = [",
            compact.alphabets.len()
        );
        for a in &compact.alphabets {
            let _ = writeln!(
                out,
                "    vasn_ir::AlphabetEntry {{ chars_start: {}, char_count: {}, aper_bits: {}, uper_bits: {}, compacted: {}, _pad: 0, max_code: {} }},",
                a.chars_start, a.char_count, a.aper_bits, a.uper_bits, a.compacted, a.max_code,
            );
        }
        let _ = writeln!(out, "];\n");
        "&IR_ALPHABETS"
    } else {
        "&[]"
    };

    let alpha_chars_ref = if !compact.alphabet_chars.is_empty() {
        let _ = write!(
            out,
            "static IR_ALPHABET_CHARS: [u32; {}] = [",
            compact.alphabet_chars.len()
        );
        for (i, &c) in compact.alphabet_chars.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            let _ = write!(out, "{c}");
        }
        let _ = writeln!(out, "];\n");
        "&IR_ALPHABET_CHARS"
    } else {
        "&[]"
    };

    let ioc_sets_ref = if !compact.ioc_sets.is_empty() {
        let _ = writeln!(
            out,
            "static IR_IOC_SETS: [vasn_ir::IocSetEntry; {}] = [",
            compact.ioc_sets.len()
        );
        for s in &compact.ioc_sets {
            let _ = writeln!(
                out,
                "    vasn_ir::IocSetEntry {{ kind: {}, extensible: {}, key_member_offset: {}, _pad: 0, base_or_keys_start: {}, types_start: {}, count: {}, criticalities_start: {} }},",
                s.kind,
                s.extensible,
                s.key_member_offset,
                s.base_or_keys_start,
                s.types_start,
                s.count,
                s.criticalities_start,
            );
        }
        let _ = writeln!(out, "];\n");
        "&IR_IOC_SETS"
    } else {
        "&[]"
    };

    let ioc_u16_ref = if !compact.ioc_keys_u16.is_empty() {
        let _ = write!(
            out,
            "static IR_IOC_KEYS_U16: [u16; {}] = [",
            compact.ioc_keys_u16.len()
        );
        for (i, &k) in compact.ioc_keys_u16.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            let _ = write!(out, "{k}");
        }
        let _ = writeln!(out, "];\n");
        "&IR_IOC_KEYS_U16"
    } else {
        "&[]"
    };

    let ioc_i64_ref = if !compact.ioc_keys_i64.is_empty() {
        let _ = write!(
            out,
            "static IR_IOC_KEYS_I64: [i64; {}] = [",
            compact.ioc_keys_i64.len()
        );
        for (i, &k) in compact.ioc_keys_i64.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            let _ = write!(out, "{k}");
        }
        let _ = writeln!(out, "];\n");
        "&IR_IOC_KEYS_I64"
    } else {
        "&[]"
    };

    let ioc_types_ref = if !compact.ioc_types.is_empty() {
        let _ = writeln!(
            out,
            "static IR_IOC_TYPES: [vasn_ir::TypeId; {}] = [",
            compact.ioc_types.len()
        );
        for &t in &compact.ioc_types {
            let _ = writeln!(out, "    vasn_ir::TypeId::new({}),", t.as_u32());
        }
        let _ = writeln!(out, "];\n");
        "&IR_IOC_TYPES"
    } else {
        "&[]"
    };

    let ioc_crits_ref = if !compact.ioc_criticalities.is_empty() {
        let _ = write!(
            out,
            "static IR_IOC_CRITICALITIES: [u8; {}] = [",
            compact.ioc_criticalities.len()
        );
        for (i, &c) in compact.ioc_criticalities.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            let _ = write!(out, "{c}");
        }
        let _ = writeln!(out, "];\n");
        "&IR_IOC_CRITICALITIES"
    } else {
        "&[]"
    };

    let roots_ref = if emit_interpreter_tables && !compact.root_types.is_empty() {
        let _ = write!(
            out,
            "static IR_ROOT_TYPES: [vasn_ir::TypeId; {}] = [",
            compact.root_types.len()
        );
        for (i, &r) in compact.root_types.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            let _ = write!(out, "vasn_ir::TypeId::new({})", r.as_u32());
        }
        let _ = writeln!(out, "];\n");
        "&IR_ROOT_TYPES"
    } else {
        "&[]"
    };

    let _ = writeln!(
        out,
        "pub static SCHEMA_IR: vasn_ir::IrTables<'static> = vasn_ir::IrTables {{"
    );
    let _ = writeln!(out, "    schema_version: {IR_SCHEMA_VERSION},");
    let _ = writeln!(out, "    aper_types: {aper_ref},");
    let _ = writeln!(out, "    uper_types: {uper_ref},");
    let _ = writeln!(out, "    members: {members_ref},");
    let _ = writeln!(out, "    ext_groups: {ext_groups_ref},");
    let _ = writeln!(out, "    enum_values: {enum_ref},");
    let _ = writeln!(out, "    wide_ranges: {wide_ref},");
    let _ = writeln!(out, "    alphabets: {alpha_ref},");
    let _ = writeln!(out, "    alphabet_chars: {alpha_chars_ref},");
    let _ = writeln!(out, "    ioc: vasn_ir::IocTables {{");
    let _ = writeln!(out, "        sets: {ioc_sets_ref},");
    let _ = writeln!(out, "        keys_u16: {ioc_u16_ref},");
    let _ = writeln!(out, "        keys_i64: {ioc_i64_ref},");
    let _ = writeln!(out, "        types: {ioc_types_ref},");
    let _ = writeln!(out, "        criticalities: {ioc_crits_ref},");
    let _ = writeln!(out, "    }},");
    let _ = writeln!(out, "    root_types: {roots_ref},");
    let _ = writeln!(out, "    debug: None,");
    let _ = writeln!(out, "}};\n");
}

/// Maximum nesting depth for cross-layer `FixedBitWindow` flattening of nested fixed-width
/// `SEQUENCE`/`SET` components (depth `0..MAX_CROSS_LAYER_FUSE_DEPTH`).
pub const MAX_CROSS_LAYER_FUSE_DEPTH: usize = 4;

/// Kind of fixed-width item packed inside a `FixedBitWindow` run.
#[derive(Clone, Debug)]
pub enum FusedBitKind {
    /// Leaf scalar (`Boolean`, constrained `Integer`, `Enumerated`, inline `BitString`).
    Scalar {
        /// Concrete `TypeId` of the leaf scalar.
        concrete_tid: TypeId,
    },
    /// Recursively flattened mandatory fixed-width `SEQUENCE`/`SET` child.
    NestedSeq {
        /// Concrete `TypeId` of the nested `SEQUENCE`/`SET`.
        seq_tid: TypeId,
        /// Flattened children whose `bit_offset`s are relative to this `NestedSeq`'s start bit.
        children: Vec<FusedBitField>,
    },
}

/// Describes one fixed-width item (leaf scalar or recursively flattened `SEQUENCE`/`SET`)
/// eligible for `FixedBitWindow` fusion.
#[derive(Clone, Debug)]
pub struct FusedBitField {
    /// Member offset inside the immediately enclosing `SEQUENCE`/`SET`.
    pub member_offset: usize,
    /// Bit offset (MSB-first) within the enclosing window or nested `SEQUENCE`/`SET`.
    pub bit_offset: u32,
    /// Exact bit width (`1..=64`).
    pub width: u32,
    /// Leaf scalar or recursively flattened nested `SEQUENCE`/`SET`.
    pub kind: FusedBitKind,
}

impl FusedBitField {
    /// Returns the total number of leaf scalar fields covered by this item (`1` for a scalar,
    /// or the sum of descendant leaf counts for a `NestedSeq`).
    pub fn leaf_count(&self) -> usize {
        match &self.kind {
            FusedBitKind::Scalar { .. } => 1,
            FusedBitKind::NestedSeq { children, .. } => {
                children.iter().map(Self::leaf_count).sum()
            }
        }
    }

    /// Appends every descendant `NestedSeq` `TypeId` (pre-order) to `out` for multi-layer
    /// `required_unroll` tracking.
    pub fn collect_nested_seqs(&self, out: &mut Vec<TypeId>) {
        if let FusedBitKind::NestedSeq { seq_tid, children } = &self.kind {
            out.push(*seq_tid);
            for child in children {
                child.collect_nested_seqs(out);
            }
        }
    }
}

/// Checks if a mandatory root member is eligible for Tier 2 `FixedBitWindow` fusion (unaligned
/// fixed bit width `1..=64` with zero alignment padding in `rule`).
pub fn fused_field_bit_width(
    tables: &IrTables<'_>,
    rule: CodegenRule,
    m: &MemberEntry,
) -> Option<(TypeId, u32)> {
    if m.has_preamble_bit() || m.is_extension() {
        return None;
    }
    let concrete = resolve_alias(tables, m.type_id);
    match rule {
        CodegenRule::Aper => {
            let d = tables.aper_type(concrete)?;
            if d.is_extensible()
                || TypeFlags::has(d.flags, TypeFlags::ALIGN_BEFORE)
                || TypeFlags::has(d.flags, TypeFlags::ALIGN_PAYLOAD)
            {
                return None;
            }
            match d.type_kind()? {
                TypeKind::Boolean => Some((concrete, 1)),
                TypeKind::Integer => {
                    if d.regime() == Some(AperRegime::ConstrainedBitField)
                        && (1..=8).contains(&d.bit_width)
                        && d.payload_start == NO_PAYLOAD
                    {
                        Some((concrete, u32::from(d.bit_width)))
                    } else {
                        None
                    }
                }
                TypeKind::Enumerated => {
                    if d.regime() == Some(AperRegime::ConstrainedBitField)
                        && (1..=8).contains(&d.bit_width)
                        && d.payload_count >= 2
                    {
                        Some((concrete, u32::from(d.bit_width)))
                    } else {
                        None
                    }
                }
                TypeKind::BitString => {
                    let bits = is_inline_bit_string(tables, concrete)?;
                    if (1..=16).contains(&bits) {
                        Some((concrete, bits))
                    } else {
                        None
                    }
                }
                _ => None,
            }
        }
        CodegenRule::Uper => {
            let d = tables.uper_type(concrete)?;
            if d.is_extensible() {
                return None;
            }
            match d.type_kind()? {
                TypeKind::Boolean => Some((concrete, 1)),
                TypeKind::Integer => {
                    if d.regime() == Some(UperRegime::ConstrainedBitField)
                        && (1..=64).contains(&d.bit_width)
                        && d.payload_start == NO_PAYLOAD
                    {
                        Some((concrete, u32::from(d.bit_width)))
                    } else {
                        None
                    }
                }
                TypeKind::Enumerated => {
                    if d.regime() == Some(UperRegime::ConstrainedBitField)
                        && (1..=32).contains(&d.bit_width)
                        && d.payload_count >= 2
                    {
                        Some((concrete, u32::from(d.bit_width)))
                    } else {
                        None
                    }
                }
                TypeKind::BitString => {
                    let bits = is_inline_bit_string(tables, concrete)?;
                    if (1..=64).contains(&bits) {
                        Some((concrete, bits))
                    } else {
                        None
                    }
                }
                _ => None,
            }
        }
    }
}

/// Recursively analyzes whether `raw_seq_tid` is a pure fixed-width non-extensible
/// `SEQUENCE`/`SET` (`preamble_bits == 0`, `ext_count == 0`, `payload_count >= 1`, no boxed or
/// keyed `OpenType` members, no 0-bit/`NULL` members, total width in `1..=64` bits) within
/// `depth < MAX_CROSS_LAYER_FUSE_DEPTH`.
///
/// Returned child `bit_offset`s are 0-based relative to the start of `raw_seq_tid`.
pub(crate) fn analyze_fixed_width_seq(
    tables: &IrTables<'_>,
    rule: CodegenRule,
    raw_seq_tid: TypeId,
    boxed_edges: &BTreeSet<(TypeId, BoxEdge)>,
    recursive_types: &BTreeSet<TypeId>,
    depth: usize,
) -> Option<(Vec<FusedBitField>, u32)> {
    if depth >= MAX_CROSS_LAYER_FUSE_DEPTH {
        return None;
    }
    let seq_tid = resolve_alias(tables, raw_seq_tid);
    if recursive_types.contains(&seq_tid) {
        return None;
    }
    let desc = tables.aper_type(seq_tid)?;
    if !matches!(desc.type_kind(), Some(TypeKind::Sequence | TypeKind::Set)) {
        return None;
    }
    if desc.is_extensible()
        || desc.ext_count != 0
        || desc.preamble_bits != 0
        || desc.payload_count == 0
    {
        return None;
    }
    if rule == CodegenRule::Aper
        && (TypeFlags::has(desc.flags, TypeFlags::ALIGN_BEFORE)
            || TypeFlags::has(desc.flags, TypeFlags::ALIGN_PAYLOAD))
    {
        return None;
    }

    let start = desc.payload_start as usize;
    let root_cnt = usize::from(desc.payload_count);
    let members = tables.members.get(start..start + root_cnt)?;
    let mut children = Vec::with_capacity(root_cnt);
    let mut total_bits = 0u32;

    for (offset, m) in members.iter().enumerate() {
        if m.has_preamble_bit()
            || m.is_extension()
            || boxed_edges.contains(&(seq_tid, BoxEdge::Member(offset)))
            || seq_member_open_type_key(tables, seq_tid, offset).is_some()
        {
            return None;
        }
        let field = if let Some((concrete_tid, w)) = fused_field_bit_width(tables, rule, m) {
            if w == 0 || total_bits + w > 64 {
                return None;
            }
            FusedBitField {
                member_offset: offset,
                bit_offset: total_bits,
                width: w,
                kind: FusedBitKind::Scalar { concrete_tid },
            }
        } else {
            let child_concrete = resolve_alias(tables, m.type_id);
            let (grand_children, w) = analyze_fixed_width_seq(
                tables,
                rule,
                child_concrete,
                boxed_edges,
                recursive_types,
                depth + 1,
            )?;
            if w == 0 || total_bits + w > 64 {
                return None;
            }
            FusedBitField {
                member_offset: offset,
                bit_offset: total_bits,
                width: w,
                kind: FusedBitKind::NestedSeq {
                    seq_tid: child_concrete,
                    children: grand_children,
                },
            }
        };
        total_bits += field.width;
        children.push(field);
    }

    if total_bits == 0 || total_bits > 64 {
        return None;
    }
    Some((children, total_bits))
}

/// Groups consecutive fixed-width mandatory root members (scalars or recursively flattened
/// fixed-width `SEQUENCE`/`SET`s) of a `SEQUENCE`/`SET` into `FixedBitWindow` runs (`>= 2`
/// consecutive parent items summing to `2..=64` bits) for single-load
/// `vasn_simd::ops::bit_window::{extract_field, pack_field}` specialization.
pub fn find_fused_bit_runs(
    tables: &IrTables<'_>,
    rule: CodegenRule,
    seq_tid: TypeId,
    boxed_edges: &BTreeSet<(TypeId, BoxEdge)>,
    recursive_types: &BTreeSet<TypeId>,
) -> Vec<(usize, Vec<FusedBitField>, u32)> {
    let Some(desc) = tables.aper_type(seq_tid) else {
        return Vec::new();
    };
    let start = desc.payload_start as usize;
    let root_cnt = usize::from(desc.payload_count);
    let mut runs = Vec::new();
    let mut i = 0usize;

    while i < root_cnt {
        let mut run = Vec::new();
        let mut total_bits = 0u32;
        let run_start = i;
        while i < root_cnt {
            let m = &tables.members[start + i];
            if m.has_preamble_bit()
                || m.is_extension()
                || boxed_edges.contains(&(seq_tid, BoxEdge::Member(i)))
                || seq_member_open_type_key(tables, seq_tid, i).is_some()
            {
                break;
            }
            let item = if let Some((concrete_tid, w)) = fused_field_bit_width(tables, rule, m) {
                if total_bits + w > 64 {
                    break;
                }
                FusedBitField {
                    member_offset: i,
                    bit_offset: total_bits,
                    width: w,
                    kind: FusedBitKind::Scalar { concrete_tid },
                }
            } else {
                let child_concrete = resolve_alias(tables, m.type_id);
                let Some((children, w)) = analyze_fixed_width_seq(
                    tables,
                    rule,
                    child_concrete,
                    boxed_edges,
                    recursive_types,
                    0,
                ) else {
                    break;
                };
                if total_bits + w > 64 {
                    break;
                }
                FusedBitField {
                    member_offset: i,
                    bit_offset: total_bits,
                    width: w,
                    kind: FusedBitKind::NestedSeq {
                        seq_tid: child_concrete,
                        children,
                    },
                }
            };
            total_bits += item.width;
            run.push(item);
            i += 1;
        }
        if run.len() >= 2 && total_bits >= 2 {
            runs.push((run_start, run, total_bits));
        } else if run.is_empty() {
            i += 1;
        }
    }

    runs
}

/// Describes a contiguous run of `>= 8` non-extension `OPTIONAL`/`DEFAULT` root members
/// (none of which are keyed `OpenType`s) eligible for 1-layer sparse `PreambleScan` codegen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SparsePreambleRun {
    /// Starting member offset in `0..root_cnt` where this contiguous optional run begins.
    pub member_start: usize,
    /// Number of contiguous optional/default root members in this run (`>= 8`).
    pub member_count: usize,
    /// Starting bit position (`0..opt_count`) in the root preamble bitmap.
    pub opt_bit_start: usize,
}

/// Minimum contiguous optional/default root member run length for `SparsePreambleRun` emission.
pub const MIN_SPARSE_PREAMBLE_RUN: usize = 8;

/// Finds all contiguous runs of `>= 8` optional/default non-extension, non-keyed-`OpenType`
/// root members in `seq_tid` for sparse `leading_zeros()` / `extract_set_indices` codegen.
///
/// Member ranges returned here are strictly disjoint from `FixedBitWindow` runs (which only
/// cover mandatory `!m.has_preamble_bit()` root members).
pub fn find_sparse_preamble_runs(
    tables: &IrTables<'_>,
    seq_tid: TypeId,
) -> Vec<SparsePreambleRun> {
    let Some(desc) = tables.aper_type(seq_tid) else {
        return Vec::new();
    };
    let start = desc.payload_start as usize;
    let root_cnt = usize::from(desc.payload_count);
    let Some(members) = tables.members.get(start..start + root_cnt) else {
        return Vec::new();
    };

    let mut runs = Vec::new();
    let mut opt_pos = 0usize;
    let mut run_member_start: Option<usize> = None;
    let mut run_opt_start = 0usize;
    let mut run_len = 0usize;

    let flush = |runs: &mut Vec<SparsePreambleRun>,
                 run_member_start: &mut Option<usize>,
                 run_opt_start: usize,
                 run_len: &mut usize| {
        if let Some(ms) = run_member_start.take() {
            if *run_len >= MIN_SPARSE_PREAMBLE_RUN {
                runs.push(SparsePreambleRun {
                    member_start: ms,
                    member_count: *run_len,
                    opt_bit_start: run_opt_start,
                });
            }
        }
        *run_len = 0;
    };

    for (i, m) in members.iter().enumerate() {
        let has_bit = m.has_preamble_bit();
        let eligible = has_bit
            && !m.is_extension()
            && seq_member_open_type_key(tables, seq_tid, i).is_none();
        if eligible {
            if run_member_start.is_none() {
                run_member_start = Some(i);
                run_opt_start = opt_pos;
                run_len = 1;
            } else {
                run_len += 1;
            }
        } else {
            flush(&mut runs, &mut run_member_start, run_opt_start, &mut run_len);
        }
        if has_bit {
            opt_pos += 1;
        }
    }
    flush(&mut runs, &mut run_member_start, run_opt_start, &mut run_len);

    runs
}

/// Computes the MSB-aligned `u64` bitmask expression for a [`SparsePreambleRun`] when
/// `opt_count <= 64`, masking off any fused extension bit in APER when `member_count < 64`.
pub fn sparse_preamble_u64_rem_expr(opt_count: usize, srun: &SparsePreambleRun) -> String {
    let shift = opt_count - (srun.opt_bit_start + srun.member_count);
    let shifted = if shift == 0 {
        "preamble".to_owned()
    } else {
        format!("(preamble >> {shift})")
    };
    let masked = if srun.member_count == 64 {
        shifted
    } else {
        let mask = (1u64 << srun.member_count) - 1;
        format!("({shifted} & 0x{mask:x}u64)")
    };
    let align_shift = 64 - srun.member_count;
    if align_shift == 0 {
        masked
    } else {
        format!("{masked} << {align_shift}")
    }
}

/// Emits packed byte-array preamble construction, bulk `BitWriter::write_unaligned_bytes`, and
/// `vasn_simd::ops::preamble::extract_set_indices` for `opt_count > 64` when sparse runs exist.
pub fn emit_wide_preamble_encode_and_scan(
    out: &mut String,
    opt_root_indices: &[usize],
    field_names: &[String],
) {
    let opt_count = opt_root_indices.len();
    let byte_len = opt_count.div_ceil(8);
    let full = opt_count >> 3;
    let rem = opt_count & 7;
    let _ = writeln!(out, "        let mut preamble = [0u8; {byte_len}];");
    for byte_idx in 0..byte_len {
        let bit_start = byte_idx * 8;
        let bit_end = (bit_start + 8).min(opt_count);
        let mut terms = Vec::with_capacity(bit_end - bit_start);
        for (k, &m_idx) in opt_root_indices[bit_start..bit_end].iter().enumerate() {
            let fname = &field_names[m_idx];
            let sh = 7 - k;
            if sh == 0 {
                terms.push(format!("(self.{fname}.is_some() as u8)"));
            } else {
                terms.push(format!("((self.{fname}.is_some() as u8) << {sh})"));
            }
        }
        let _ = writeln!(out, "        preamble[{byte_idx}] = {};", terms.join(" | "));
    }
    if full > 0 {
        let _ = writeln!(
            out,
            "        writer.write_unaligned_bytes(&preamble[..{full}])?;"
        );
    }
    if rem > 0 {
        let _ = writeln!(
            out,
            "        writer.write_bits((preamble[{full}] >> {}) as u64, {rem})?;",
            8 - rem
        );
    }
    let _ = writeln!(out, "        let mut __present_idx = [0u16; {opt_count}];");
    let _ = writeln!(
        out,
        "        let __present_len = vasn_simd::ops::preamble::extract_set_indices(&preamble, {opt_count}, &mut __present_idx);"
    );
}

