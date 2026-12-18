//! Shared IR navigation, IOC key resolution, alphabet tables, and extension-group helpers.

use vasn_ir::{
    AlphabetId, AperTypeDesc, DebugMeta, EnumValueEntry, ExtGroupEntry, ExtGroupId, IocSetId,
    IrTables, MemberEntry, MemberFlags, MemberId, NO_EXT_GROUP, NO_PAYLOAD, TypeId, TypeKind,
};
use vasn_value::{NodeView, ValueTree};

use crate::error::TracerError;

/// Maximum recursive ASN.1 container nesting depth permitted during tracing decode and encode
/// to prevent stack-overflow DoS on malicious deeply nested or recursive schemas.
pub const MAX_NESTING_DEPTH: usize = 64;

/// Follows any `TypeKind::Alias` chain to the underlying concrete [`TypeId`].
pub fn resolve_alias(tables: &IrTables<'_>, mut tid: TypeId) -> Result<TypeId, TracerError> {
    for _ in 0..64 {
        let Some(desc) = tables.aper_type(tid) else {
            return Err(TracerError::encode(format!("invalid TypeId {tid}")));
        };
        if desc.type_kind() == Some(TypeKind::Alias) {
            tid = TypeId::new(desc.payload_start);
        } else {
            return Ok(tid);
        }
    }
    Err(TracerError::encode(format!(
        "cyclic TypeKind::Alias chain starting at {tid}"
    )))
}

/// Returns `(lb, Some(ub))` for a constrained integer descriptor (handling inline vs `WideRangeEntry`).
pub fn resolve_constrained_int_bounds(
    tables: &IrTables<'_>,
    lb_or_aux: i64,
    range_or_ub: u32,
    payload_start: u32,
) -> Result<(i128, i128), TracerError> {
    if payload_start != NO_PAYLOAD {
        let wid = vasn_ir::WideRangeId::new(payload_start);
        let wide = tables
            .wide_range(wid)
            .ok_or_else(|| TracerError::encode(format!("invalid {wid}")))?;
        Ok((wide.lb, wide.ub))
    } else {
        let lb = i128::from(lb_or_aux);
        let range = u128::from(range_or_ub);
        if range == 0 {
            return Err(TracerError::encode("constrained integer has zero range"));
        }
        let ub = lb.wrapping_add((range - 1) as i128);
        Ok((lb, ub))
    }
}

/// Returns the inclusive lower bound `lb` for a semi-constrained integer descriptor.
pub fn resolve_semi_constrained_lb(
    tables: &IrTables<'_>,
    lb_or_aux: i64,
    payload_start: u32,
) -> Result<i128, TracerError> {
    if payload_start != NO_PAYLOAD {
        let wid = vasn_ir::WideRangeId::new(payload_start);
        let wide = tables
            .wide_range(wid)
            .ok_or_else(|| TracerError::encode(format!("invalid {wid}")))?;
        Ok(wide.lb)
    } else {
        Ok(i128::from(lb_or_aux))
    }
}

/// Single logical entry in a `SEQUENCE`/`SET` extension-addition presence bitmap (`X.691 §19.7`).
#[derive(Copy, Clone, Debug)]
pub enum ExtSlot {
    /// Standalone extension component occupying 1 bit in the extension bitmap.
    Single {
        /// Member table index of the standalone extension component.
        member_id: MemberId,
        /// Member descriptor.
        member: MemberEntry,
    },
    /// Versioned `[[ ... ]]` `ExtensionAdditionGroup` occupying 1 bit in the extension bitmap.
    Group {
        /// Extension group table index.
        group_id: ExtGroupId,
        /// Extension group descriptor.
        group: ExtGroupEntry,
    },
}

/// Collects the ordered extension-addition bitmap slots for a `SEQUENCE` or `SET`.
pub fn collect_ext_slots(
    tables: &IrTables<'_>,
    payload_start: u32,
    payload_count: u16,
    ext_count: u16,
) -> Result<Vec<ExtSlot>, TracerError> {
    let mut slots = Vec::new();
    let ext_start = payload_start as usize + usize::from(payload_count);
    let ext_end = ext_start + usize::from(ext_count);
    let mut i = ext_start;
    while i < ext_end {
        let member = *tables
            .members
            .get(i)
            .ok_or_else(|| TracerError::encode("extension member index out of bounds"))?;
        if member.ext_group_idx == NO_EXT_GROUP {
            slots.push(ExtSlot::Single {
                member_id: MemberId::new(i as u32),
                member,
            });
            i += 1;
        } else {
            let group_id = ExtGroupId::new(u32::from(member.ext_group_idx));
            let group = *tables
                .ext_group(group_id)
                .ok_or_else(|| TracerError::encode(format!("invalid {group_id}")))?;
            slots.push(ExtSlot::Group { group_id, group });
            let step = usize::from(group.member_count).max(1);
            i += step;
        }
    }
    Ok(slots)
}

/// Counts the exact number of root `OPTIONAL`/`DEFAULT` preamble bits for a `SEQUENCE`/`SET`.
pub fn count_root_preamble_bits(tables: &IrTables<'_>, desc: &AperTypeDesc) -> usize {
    if desc.preamble_bits != vasn_ir::PREAMBLE_BITS_OVERFLOW {
        return usize::from(desc.preamble_bits);
    }
    let Some(root_members) = tables.member_slice(desc.payload_start, desc.payload_count) else {
        return 0;
    };
    root_members.iter().filter(|m| m.has_preamble_bit()).count()
}

/// Enclosing `SEQUENCE` key context frame for X.682 `@id` / `@..id` Open Type IOC lookup.
#[derive(Clone, Debug, Default)]
pub struct KeyFrame {
    /// Decoded/encoded integer or enum values indexed by local member index within the `SEQUENCE`.
    pub member_keys: Vec<Option<i64>>,
    /// First `MemberFlags::UNIQUE` key value seen in this `SEQUENCE` (for outer `@..key` references).
    pub unique_key: Option<i64>,
}

/// Resolves the IOC key for an `OpenType` field from the enclosing `SEQUENCE` key stack.
pub fn resolve_ioc_key(
    tables: &IrTables<'_>,
    ioc_set_id: IocSetId,
    current_member_local_idx: Option<usize>,
    key_stack: &[KeyFrame],
) -> Option<i64> {
    let set = tables.ioc.set(ioc_set_id)?;
    let offset = set.key_member_offset;
    if offset != 0 {
        // Sibling `@key` in the innermost enclosing SEQUENCE.
        let frame = key_stack.last()?;
        let self_idx = current_member_local_idx?;
        let target_idx = isize::try_from(self_idx).ok()?.checked_add(isize::from(offset))?;
        let target_usize = usize::try_from(target_idx).ok()?;
        frame.member_keys.get(target_usize).copied().flatten()
    } else {
        // Outer `@..key` reference: walk outward from parent SEQUENCEs to find a UNIQUE key first,
        // then fall back to the first decoded integer/enum key in an enclosing outer SEQUENCE.
        for frame in key_stack.iter().rev() {
            if let Some(k) = frame.unique_key {
                return Some(k);
            }
        }
        for frame in key_stack.iter().rev().skip(1) {
            if let Some(k) = frame.member_keys.iter().copied().flatten().next() {
                return Some(k);
            }
        }
        None
    }
}

/// Resolves an IOC lookup to a concrete target [`TypeId`] if matched.
pub fn lookup_open_type_target(
    tables: &IrTables<'_>,
    ioc_set_id: IocSetId,
    current_member_local_idx: Option<usize>,
    key_stack: &[KeyFrame],
) -> (Option<TypeId>, vasn_ir::IocLookupResult) {
    if !ioc_set_id.is_valid() {
        return (None, vasn_ir::IocLookupResult::UnknownExtensible);
    }
    let Some(key) = resolve_ioc_key(tables, ioc_set_id, current_member_local_idx, key_stack) else {
        return (None, vasn_ir::IocLookupResult::UnknownExtensible);
    };
    let res = tables.ioc.lookup(ioc_set_id, key);
    match res {
        vasn_ir::IocLookupResult::Matched(tid) => (Some(tid), res),
        other => (None, other),
    }
}

/// Extracts an `i64` IOC key from a `ValueTree` node (`Int` or `Enum`).
pub fn extract_node_key(node: NodeView<'_>) -> Option<i64> {
    if let Some(v) = node.as_i128() {
        return i64::try_from(v).ok();
    }
    if let Some(e) = node.as_enum() {
        return Some(e.value);
    }
    None
}

/// Builds a [`KeyFrame`] from an already-constructed `SEQUENCE` [`NodeView`] (used during encoding
/// and JSON/XER/ASN.1 deserialization).
pub fn build_key_frame_from_node(
    tables: &IrTables<'_>,
    seq_desc: &AperTypeDesc,
    seq_node: NodeView<'_>,
) -> KeyFrame {
    let total = usize::from(seq_desc.payload_count) + usize::from(seq_desc.ext_count);
    let mut frame = KeyFrame {
        member_keys: vec![None; total],
        unique_key: None,
    };
    let base = seq_desc.payload_start as usize;
    for child in seq_node.children() {
        let mid = child.member_id();
        if !mid.is_valid() {
            continue;
        }
        let m_idx = mid.index();
        if m_idx >= base && m_idx < base + total {
            let local_idx = m_idx - base;
            if let Some(k) = extract_node_key(child) {
                frame.member_keys[local_idx] = Some(k);
                if let Some(m_entry) = tables.member(mid) {
                    if MemberFlags::has(m_entry.flags, MemberFlags::UNIQUE)
                        && frame.unique_key.is_none()
                    {
                        frame.unique_key = Some(k);
                    }
                }
            }
        }
    }
    frame
}

/// Returns the built-in canonical alphabet for `NumericString` (`X.680 §41 Table 9`).
pub const NUMERIC_STRING_CHARS: &[u32] = &[
    b' ' as u32,
    b'0' as u32,
    b'1' as u32,
    b'2' as u32,
    b'3' as u32,
    b'4' as u32,
    b'5' as u32,
    b'6' as u32,
    b'7' as u32,
    b'8' as u32,
    b'9' as u32,
];

/// Resolves the sorted permitted alphabet slice for a known-multiplier character string, if a
/// custom `AlphabetId` is attached or it is `NumericString`.
pub fn char_string_alphabet<'a>(
    tables: &'a IrTables<'a>,
    kind: TypeKind,
    payload_start: u32,
) -> Option<&'a [u32]> {
    if payload_start != NO_PAYLOAD {
        tables.alphabet_chars_slice(AlphabetId::new(payload_start))
    } else if kind == TypeKind::NumericString {
        Some(NUMERIC_STRING_CHARS)
    } else {
        None
    }
}

/// Decodes a single character codepoint from its PER wire value (`X.691 §30.5.4`).
pub fn decode_char_codepoint(
    tables: &IrTables<'_>,
    kind: TypeKind,
    payload_start: u32,
    compacted: bool,
    wire_val: u32,
    bit_offset: u32,
) -> Result<char, TracerError> {
    let cp = if compacted {
        let alpha = char_string_alphabet(tables, kind, payload_start).ok_or_else(|| {
            TracerError::decode(
                bit_offset,
                format!("compacted character string {kind:?} missing alphabet table"),
            )
        })?;
        *alpha.get(wire_val as usize).ok_or_else(|| {
            TracerError::decode(
                bit_offset,
                format!(
                    "compacted char index {wire_val} out of bounds (alphabet len {})",
                    alpha.len()
                ),
            )
        })?
    } else {
        wire_val
    };
    char::from_u32(cp).ok_or_else(|| {
        TracerError::decode(bit_offset, format!("invalid Unicode scalar U+{cp:04X}"))
    })
}

/// Encodes a single `char` to its PER wire value (`X.691 §30.5.4`).
pub fn encode_char_codepoint(
    tables: &IrTables<'_>,
    kind: TypeKind,
    payload_start: u32,
    compacted: bool,
    ch: char,
) -> Result<u32, TracerError> {
    let cp = ch as u32;
    if compacted {
        let alpha = char_string_alphabet(tables, kind, payload_start).ok_or_else(|| {
            TracerError::encode(format!(
                "compacted character string {kind:?} missing alphabet table"
            ))
        })?;
        let idx = alpha.binary_search(&cp).map_err(|_| {
            TracerError::encode(format!(
                "character '{ch}' (U+{cp:04X}) not in permitted alphabet for {kind:?}"
            ))
        })?;
        Ok(idx as u32)
    } else {
        if let Some(alpha) = char_string_alphabet(tables, kind, payload_start) {
            if alpha.binary_search(&cp).is_err() {
                return Err(TracerError::encode(format!(
                    "character '{ch}' (U+{cp:04X}) not in permitted alphabet for {kind:?}"
                )));
            }
        }
        Ok(cp)
    }
}

/// Looks up an enumeration entry and its identifier name given `(wire_index, is_extension)`.
pub fn lookup_enum_by_wire<'a>(
    tables: &'a IrTables<'a>,
    desc: &AperTypeDesc,
    wire_index: u32,
    is_extension: bool,
) -> Option<(usize, &'a EnumValueEntry, Option<&'a str>)> {
    let slot = if !is_extension {
        if wire_index >= u32::from(desc.payload_count) {
            return None;
        }
        desc.payload_start as usize + wire_index as usize
    } else {
        if wire_index >= u32::from(desc.ext_count) {
            return None;
        }
        desc.payload_start as usize + usize::from(desc.payload_count) + wire_index as usize
    };
    let entry = tables.enum_values.get(slot)?;
    let name = tables.debug.and_then(|d| d.enum_name(slot));
    Some((slot, entry, name))
}

/// Finds an enumeration entry by its ASN.1 identifier name.
pub fn find_enum_by_name<'a>(
    tables: &'a IrTables<'a>,
    desc: &AperTypeDesc,
    name: &str,
) -> Option<&'a EnumValueEntry> {
    let debug = tables.debug?;
    let total = usize::from(desc.payload_count) + usize::from(desc.ext_count);
    let start = desc.payload_start as usize;
    for offset in 0..total {
        let slot = start + offset;
        if debug.enum_name(slot) == Some(name) {
            return tables.enum_values.get(slot);
        }
    }
    None
}

/// Computes the JSONPath-like node path (`$`, `$.field`, `$.list[0]`, `.$containing`) for provenance.
pub fn compute_node_path(tree: &ValueTree, node_id: vasn_value::NodeId, meta: Option<&DebugMeta<'_>>) -> String {
    let Some(node) = tree.node(node_id) else {
        return "$".to_owned();
    };
    let mut segments: Vec<String> = Vec::new();
    let mut cur = node;
    while let Some(parent) = cur.parent() {
        match parent.kind() {
            vasn_value::ValueKind::Sequence { .. } | vasn_value::ValueKind::Choice { .. } => {
                if let Some(mname) = meta.and_then(|m| cur.member_name(m)) {
                    segments.push(format!(".{mname}"));
                } else if let Some(unk) = cur.as_unknown_extension() {
                    segments.push(format!(".ext[{}]", unk.ext_index));
                } else {
                    segments.push(format!(".#{}", cur.member_id().as_u32()));
                }
            }
            vasn_value::ValueKind::SequenceOf(_) => {
                let idx = parent
                    .children()
                    .position(|c| c.id() == cur.id())
                    .unwrap_or(0);
                segments.push(format!("[{idx}]"));
            }
            vasn_value::ValueKind::OpenType { .. } => {
                // Transparent inline OpenType path (matches docs/vasn-json-spec.md §3).
            }
            vasn_value::ValueKind::BitString { .. } | vasn_value::ValueKind::OctetString { .. } => {
                segments.push(".$containing".to_owned());
            }
            _ => {}
        }
        cur = parent;
    }
    let mut path = String::from("$");
    for seg in segments.into_iter().rev() {
        path.push_str(&seg);
    }
    path
}

/// Formats a type name from [`DebugMeta`], falling back to `TypeId(n)`.
pub fn type_name_or_id(meta: Option<&DebugMeta<'_>>, tid: TypeId) -> String {
    meta.and_then(|m| m.type_name(tid))
        .map(str::to_owned)
        .unwrap_or_else(|| format!("{tid}"))
}

/// Returns the built-in XER / ASN.1 fallback type tag name for unnamed `SEQUENCE OF` elements.
pub fn builtin_type_tag_name(kind: TypeKind) -> &'static str {
    match kind {
        TypeKind::Boolean => "BOOLEAN",
        TypeKind::Integer => "INTEGER",
        TypeKind::Enumerated => "ENUMERATED",
        TypeKind::BitString => "BIT_STRING",
        TypeKind::OctetString => "OCTET_STRING",
        TypeKind::Null => "NULL",
        TypeKind::ObjectIdentifier => "OBJECT_IDENTIFIER",
        TypeKind::RelativeOid => "RELATIVE-OID",
        TypeKind::Sequence => "SEQUENCE",
        TypeKind::Set => "SET",
        TypeKind::SequenceOf => "SEQUENCE_OF",
        TypeKind::SetOf => "SET_OF",
        TypeKind::Choice => "CHOICE",
        TypeKind::OpenType => "OPEN_TYPE",
        TypeKind::NumericString => "NumericString",
        TypeKind::PrintableString => "PrintableString",
        TypeKind::VisibleString => "VisibleString",
        TypeKind::IA5String => "IA5String",
        TypeKind::BmpString => "BMPString",
        TypeKind::UniversalString => "UniversalString",
        TypeKind::Utf8String => "UTF8String",
        TypeKind::OtherString => "GeneralString",
        TypeKind::Real => "REAL",
        TypeKind::External => "EXTERNAL",
        TypeKind::Alias => "ALIAS",
    }
}
