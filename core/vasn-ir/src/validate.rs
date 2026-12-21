//! Structural integrity validator for [`IrTables`].
//!
//! [`IrValidator::validate`] verifies all index bounds (`TypeId`, `MemberId`, `IocSetId`,
//! `ExtGroupId`, `WideRangeId`, `AlphabetId`, `StrId`), APER/UPER descriptor parity,
//! SoA key/type lengths, strict ascending sort order of `SimdSoaU16`/`SortedI64` keys
//! and alphabet codepoints, and UTF-8 boundary validity of cold [`crate::DebugMeta`] spans.

use core::fmt;

use crate::IR_SCHEMA_VERSION;
use crate::hot::{
    AperRegime, MemberFlags, NO_DEFAULT_OR_IOC, NO_EXT_GROUP, NO_PAYLOAD, SimdOpHint, StorageRepr,
    TypeKind, EmitMode, UperRegime,
};
use crate::ids::{AlphabetId, ExtGroupId, IocSetId, MemberId, StrId, TypeId, WideRangeId};
use crate::ioc::{IocDispatchKind, NO_CRITICALITIES};
use crate::tables::IrTables;

/// Detailed validation failure returned by [`IrValidator::validate`].
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum IrValidationError {
    /// `IrTables::schema_version` does not match [`IR_SCHEMA_VERSION`].
    SchemaVersionMismatch {
        /// Expected schema version.
        expected: u32,
        /// Actual schema version found in tables.
        actual: u32,
    },
    /// `aper_types.len()` does not equal `uper_types.len()`.
    TypeTableLengthMismatch {
        /// Length of `aper_types`.
        aper_len: usize,
        /// Length of `uper_types`.
        uper_len: usize,
    },
    /// APER and UPER descriptors at `type_id` disagree on `kind` or shared payload slice coordinates.
    AperUperParityMismatch {
        /// Type index where APER and UPER descriptors diverged.
        type_id: TypeId,
    },
    /// Invalid `TypeKind` discriminant at `type_id`.
    InvalidTypeKind {
        /// Type index with an unknown `kind` byte.
        type_id: TypeId,
        /// Raw invalid `u8` value.
        raw: u8,
    },
    /// Invalid `AperRegime` discriminant at `type_id`.
    InvalidAperRegime {
        /// Type index with an unknown `aper_regime` byte.
        type_id: TypeId,
        /// Raw invalid `u8` value.
        raw: u8,
    },
    /// Invalid `UperRegime` discriminant at `type_id`.
    InvalidUperRegime {
        /// Type index with an unknown `uper_regime` byte.
        type_id: TypeId,
        /// Raw invalid `u8` value.
        raw: u8,
    },
    /// Invalid `EmitMode`, `SimdOpHint`, or `StorageRepr` discriminant at `type_id`.
    InvalidMetadataDiscriminant {
        /// Type index with an invalid metadata enum byte.
        type_id: TypeId,
    },
    /// Referenced [`TypeId`] is `INVALID` or out of bounds.
    TypeIdOutOfBounds {
        /// Out-of-bounds target `TypeId`.
        target: TypeId,
        /// Number of types in the table.
        type_count: usize,
    },
    /// Referenced `members` slice `[start .. start + len]` exceeds `members.len()`.
    MemberRangeOutOfBounds {
        /// Start index in `members`.
        start: u32,
        /// Requested item count.
        count: u32,
        /// Length of `members`.
        table_len: usize,
    },
    /// Referenced `enum_values` slice exceeds `enum_values.len()`.
    EnumRangeOutOfBounds {
        /// Owning `ENUMERATED` type ID.
        type_id: TypeId,
        /// Start index in `enum_values`.
        start: u32,
        /// Requested item count.
        count: u32,
        /// Length of `enum_values`.
        table_len: usize,
    },
    /// Referenced [`IocSetId`] is out of bounds.
    IocSetIdOutOfBounds {
        /// Out-of-bounds `IocSetId`.
        set_id: IocSetId,
        /// Length of `ioc.sets`.
        set_count: usize,
    },
    /// Referenced [`ExtGroupId`] on a member is out of bounds.
    ExtGroupIdOutOfBounds {
        /// Member referencing the invalid group.
        member_id: MemberId,
        /// Out-of-bounds group ID.
        group_id: ExtGroupId,
        /// Length of `ext_groups`.
        group_count: usize,
    },
    /// `ExtGroupEntry::preamble_bits` exceeds `ExtGroupEntry::member_count`.
    ExtGroupPreambleOverflow {
        /// Group with inconsistent `preamble_bits`.
        group_id: ExtGroupId,
        /// Declared preamble bit count.
        preamble_bits: u16,
        /// Declared member count.
        member_count: u16,
    },
    /// Referenced [`WideRangeId`] is out of bounds.
    WideRangeIdOutOfBounds {
        /// Type referencing the invalid wide range.
        type_id: TypeId,
        /// Out-of-bounds `WideRangeId`.
        wide_id: WideRangeId,
        /// Length of `wide_ranges`.
        table_len: usize,
    },
    /// `WideRangeEntry` has `lb > ub`.
    InvalidWideRangeBounds {
        /// Index of the malformed wide range entry.
        wide_id: WideRangeId,
    },
    /// Referenced [`AlphabetId`] is out of bounds.
    AlphabetIdOutOfBounds {
        /// Type referencing the invalid alphabet.
        type_id: TypeId,
        /// Out-of-bounds `AlphabetId`.
        alphabet_id: AlphabetId,
        /// Length of `alphabets`.
        table_len: usize,
    },
    /// `AlphabetEntry` codepoint slice exceeds `alphabet_chars.len()`.
    AlphabetCharsOutOfBounds {
        /// Malformed alphabet index.
        alphabet_id: AlphabetId,
        /// Start offset in `alphabet_chars`.
        start: u32,
        /// Codepoint count.
        count: u32,
        /// Length of `alphabet_chars`.
        table_len: usize,
    },
    /// `AlphabetEntry` codepoints are not strictly sorted ascending.
    AlphabetCharsUnsorted {
        /// Alphabet index whose codepoints are unsorted or contain duplicates.
        alphabet_id: AlphabetId,
        /// First offending offset within the alphabet slice.
        index: usize,
    },
    /// `AlphabetEntry` has an invalid `aper_bits` or `uper_bits` width.
    InvalidAlphabetBitWidth {
        /// Alphabet index with an invalid bit width.
        alphabet_id: AlphabetId,
        /// Declared APER bit width `b_A`.
        aper_bits: u8,
        /// Declared UPER bit width `b_U`.
        uper_bits: u8,
    },
    /// Invalid [`IocDispatchKind`] discriminant in `ioc.sets`.
    InvalidIocDispatchKind {
        /// IOC set with an invalid dispatch kind byte.
        set_id: IocSetId,
        /// Raw invalid `u8` value.
        raw: u8,
    },
    /// `IocDispatchKind::Empty` has non-zero `count`.
    EmptyIocNonZeroCount {
        /// IOC set marked `Empty` with `count > 0`.
        set_id: IocSetId,
        /// Non-zero count.
        count: u32,
    },
    /// An IOC set's key, type, or criticality SoA slice exceeds its backing pool.
    IocSliceOutOfBounds {
        /// IOC set whose SoA slice is out of bounds.
        set_id: IocSetId,
    },
    /// Keys in a `SimdSoaU16` or `SortedI64` IOC set are not strictly sorted ascending.
    IocKeysUnsorted {
        /// IOC set with unsorted or duplicate keys.
        set_id: IocSetId,
        /// First offending key index within the set.
        index: usize,
    },
    /// A `DebugMeta` string span is out of bounds or not on UTF-8 character boundaries.
    InvalidDebugStrSpan {
        /// Offending `StrId`.
        str_id: StrId,
    },
    /// A `DebugMeta` name table has non-zero length that does not match its corresponding IR table.
    DebugMetaLengthMismatch {
        /// Expected table length.
        expected: usize,
        /// Actual debug name slice length.
        actual: usize,
    },
    /// A `DebugMeta` entry references an out-of-bounds `StrId`.
    DebugStrIdOutOfBounds {
        /// Offending `StrId`.
        str_id: StrId,
        /// Length of `debug.str_spans`.
        span_count: usize,
    },
}

impl fmt::Display for IrValidationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::SchemaVersionMismatch { expected, actual } => {
                write!(
                    f,
                    "IR schema version mismatch: expected {expected}, found {actual}"
                )
            }
            Self::TypeTableLengthMismatch { aper_len, uper_len } => write!(
                f,
                "APER/UPER type table length mismatch: aper={aper_len}, uper={uper_len}"
            ),
            Self::AperUperParityMismatch { type_id } => {
                write!(f, "APER/UPER descriptor parity mismatch at {type_id}")
            }
            Self::InvalidTypeKind { type_id, raw } => {
                write!(f, "invalid TypeKind ({raw}) at {type_id}")
            }
            Self::InvalidAperRegime { type_id, raw } => {
                write!(f, "invalid AperRegime ({raw}) at {type_id}")
            }
            Self::InvalidUperRegime { type_id, raw } => {
                write!(f, "invalid UperRegime ({raw}) at {type_id}")
            }
            Self::InvalidMetadataDiscriminant { type_id } => {
                write!(
                    f,
                    "invalid EmitMode/SimdOpHint/StorageRepr discriminant at {type_id}"
                )
            }
            Self::TypeIdOutOfBounds { target, type_count } => {
                write!(f, "{target} out of bounds (type_count={type_count})")
            }
            Self::MemberRangeOutOfBounds {
                start,
                count,
                table_len,
            } => write!(
                f,
                "member slice [{start}..+{count}] out of bounds (len={table_len})"
            ),
            Self::EnumRangeOutOfBounds {
                type_id,
                start,
                count,
                table_len,
            } => write!(
                f,
                "enum slice [{start}..+{count}] for {type_id} out of bounds (len={table_len})"
            ),
            Self::IocSetIdOutOfBounds { set_id, set_count } => {
                write!(f, "{set_id} out of bounds (set_count={set_count})")
            }
            Self::ExtGroupIdOutOfBounds {
                member_id,
                group_id,
                group_count,
            } => write!(
                f,
                "{member_id} references {group_id} out of bounds (group_count={group_count})"
            ),
            Self::ExtGroupPreambleOverflow {
                group_id,
                preamble_bits,
                member_count,
            } => write!(
                f,
                "{group_id} preamble_bits ({preamble_bits}) > member_count ({member_count})"
            ),
            Self::WideRangeIdOutOfBounds {
                type_id,
                wide_id,
                table_len,
            } => write!(
                f,
                "{type_id} references {wide_id} out of bounds (len={table_len})"
            ),
            Self::InvalidWideRangeBounds { wide_id } => {
                write!(f, "{wide_id} has lb > ub")
            }
            Self::AlphabetIdOutOfBounds {
                type_id,
                alphabet_id,
                table_len,
            } => write!(
                f,
                "{type_id} references {alphabet_id} out of bounds (len={table_len})"
            ),
            Self::AlphabetCharsOutOfBounds {
                alphabet_id,
                start,
                count,
                table_len,
            } => write!(
                f,
                "{alphabet_id} chars [{start}..+{count}] out of bounds (len={table_len})"
            ),
            Self::AlphabetCharsUnsorted { alphabet_id, index } => write!(
                f,
                "{alphabet_id} chars not strictly ascending at offset {index}"
            ),
            Self::InvalidAlphabetBitWidth {
                alphabet_id,
                aper_bits,
                uper_bits,
            } => write!(
                f,
                "{alphabet_id} has invalid bit widths aper={aper_bits}, uper={uper_bits}"
            ),
            Self::InvalidIocDispatchKind { set_id, raw } => {
                write!(f, "invalid IocDispatchKind ({raw}) at {set_id}")
            }
            Self::EmptyIocNonZeroCount { set_id, count } => {
                write!(f, "Empty {set_id} must have count=0, found {count}")
            }
            Self::IocSliceOutOfBounds { set_id } => {
                write!(f, "{set_id} SoA slice exceeds backing pool bounds")
            }
            Self::IocKeysUnsorted { set_id, index } => {
                write!(f, "{set_id} keys not strictly ascending at index {index}")
            }
            Self::InvalidDebugStrSpan { str_id } => {
                write!(
                    f,
                    "DebugMeta {str_id} span out of bounds or not on UTF-8 boundary"
                )
            }
            Self::DebugMetaLengthMismatch { expected, actual } => write!(
                f,
                "DebugMeta name slice length mismatch: expected {expected}, found {actual}"
            ),
            Self::DebugStrIdOutOfBounds { str_id, span_count } => write!(
                f,
                "DebugMeta {str_id} out of bounds (span_count={span_count})"
            ),
        }
    }
}

impl core::error::Error for IrValidationError {}

/// Stateless structural validator for [`IrTables`].
pub struct IrValidator;

impl IrValidator {
    /// Validates all structural, index-bounds, parity, and ordering invariants of `tables`.
    pub fn validate(tables: &IrTables<'_>) -> Result<(), IrValidationError> {
        if tables.schema_version != IR_SCHEMA_VERSION {
            return Err(IrValidationError::SchemaVersionMismatch {
                expected: IR_SCHEMA_VERSION,
                actual: tables.schema_version,
            });
        }

        if tables.aper_types.len() != tables.uper_types.len() {
            return Err(IrValidationError::TypeTableLengthMismatch {
                aper_len: tables.aper_types.len(),
                uper_len: tables.uper_types.len(),
            });
        }

        let type_count = tables.aper_types.len();

        // 1. Validate paired APER & UPER type descriptors.
        for (idx, (aper, uper)) in tables
            .aper_types
            .iter()
            .zip(tables.uper_types.iter())
            .enumerate()
        {
            let type_id = TypeId::new(idx as u32);
            let kind =
                TypeKind::try_from_u8(aper.kind).ok_or(IrValidationError::InvalidTypeKind {
                    type_id,
                    raw: aper.kind,
                })?;

            if aper.kind != uper.kind
                || aper.payload_start != uper.payload_start
                || aper.payload_count != uper.payload_count
                || aper.ext_count != uper.ext_count
            {
                return Err(IrValidationError::AperUperParityMismatch { type_id });
            }

            if AperRegime::try_from_u8(aper.aper_regime).is_none() {
                return Err(IrValidationError::InvalidAperRegime {
                    type_id,
                    raw: aper.aper_regime,
                });
            }
            if UperRegime::try_from_u8(uper.uper_regime).is_none() {
                return Err(IrValidationError::InvalidUperRegime {
                    type_id,
                    raw: uper.uper_regime,
                });
            }

            if EmitMode::try_from_u8(aper.emit_mode).is_none()
                || EmitMode::try_from_u8(uper.emit_mode).is_none()
                || SimdOpHint::try_from_u8(aper.simd_op_hint).is_none()
                || SimdOpHint::try_from_u8(uper.simd_op_hint).is_none()
                || StorageRepr::try_from_u8(aper.storage_repr).is_none()
                || StorageRepr::try_from_u8(uper.storage_repr).is_none()
            {
                return Err(IrValidationError::InvalidMetadataDiscriminant { type_id });
            }

            match kind {
                TypeKind::Sequence | TypeKind::Set | TypeKind::Choice => {
                    let total = u32::from(aper.payload_count) + u32::from(aper.ext_count);
                    check_slice_bounds(aper.payload_start, total, tables.members.len()).map_err(
                        |_| IrValidationError::MemberRangeOutOfBounds {
                            start: aper.payload_start,
                            count: total,
                            table_len: tables.members.len(),
                        },
                    )?;
                }
                TypeKind::SequenceOf | TypeKind::SetOf | TypeKind::Alias => {
                    check_type_id(TypeId::new(aper.payload_start), type_count)?;
                }
                TypeKind::Enumerated => {
                    let total = u32::from(aper.payload_count) + u32::from(aper.ext_count);
                    check_slice_bounds(aper.payload_start, total, tables.enum_values.len())
                        .map_err(|_| IrValidationError::EnumRangeOutOfBounds {
                            type_id,
                            start: aper.payload_start,
                            count: total,
                            table_len: tables.enum_values.len(),
                        })?;
                }
                TypeKind::OpenType => {
                    if aper.payload_start != NO_PAYLOAD {
                        let set_id = IocSetId::new(aper.payload_start);
                        if set_id.index() >= tables.ioc.sets.len() {
                            return Err(IrValidationError::IocSetIdOutOfBounds {
                                set_id,
                                set_count: tables.ioc.sets.len(),
                            });
                        }
                    }
                }
                TypeKind::Integer => {
                    if aper.payload_start != NO_PAYLOAD {
                        let wide_id = WideRangeId::new(aper.payload_start);
                        if wide_id.index() >= tables.wide_ranges.len() {
                            return Err(IrValidationError::WideRangeIdOutOfBounds {
                                type_id,
                                wide_id,
                                table_len: tables.wide_ranges.len(),
                            });
                        }
                    }
                }
                TypeKind::BitString | TypeKind::OctetString => {
                    if aper.payload_start != NO_PAYLOAD {
                        check_type_id(TypeId::new(aper.payload_start), type_count)?;
                    }
                }
                k if k.is_known_multiplier_string() && aper.payload_start != NO_PAYLOAD => {
                    let alphabet_id = AlphabetId::new(aper.payload_start);
                    if alphabet_id.index() >= tables.alphabets.len() {
                        return Err(IrValidationError::AlphabetIdOutOfBounds {
                            type_id,
                            alphabet_id,
                            table_len: tables.alphabets.len(),
                        });
                    }
                }
                _ => {}
            }
        }

        // 2. Validate member table entries.
        for (idx, member) in tables.members.iter().enumerate() {
            let member_id = MemberId::new(idx as u32);
            check_type_id(member.type_id, type_count)?;

            if member.ext_group_idx != NO_EXT_GROUP {
                let group_id = ExtGroupId::new(u32::from(member.ext_group_idx));
                if group_id.index() >= tables.ext_groups.len() {
                    return Err(IrValidationError::ExtGroupIdOutOfBounds {
                        member_id,
                        group_id,
                        group_count: tables.ext_groups.len(),
                    });
                }
            }

            if member.default_or_ioc != NO_DEFAULT_OR_IOC {
                if MemberFlags::has(member.flags, MemberFlags::OPEN_TYPE) {
                    let set_id = IocSetId::new(member.default_or_ioc);
                    if set_id.index() >= tables.ioc.sets.len() {
                        return Err(IrValidationError::IocSetIdOutOfBounds {
                            set_id,
                            set_count: tables.ioc.sets.len(),
                        });
                    }
                } else if MemberFlags::has(member.flags, MemberFlags::CONTAINING) {
                    check_type_id(TypeId::new(member.default_or_ioc), type_count)?;
                }
            }
        }

        // 3. Validate extension addition groups.
        for (idx, group) in tables.ext_groups.iter().enumerate() {
            let group_id = ExtGroupId::new(idx as u32);
            check_slice_bounds(
                group.member_start,
                u32::from(group.member_count),
                tables.members.len(),
            )
            .map_err(|_| IrValidationError::MemberRangeOutOfBounds {
                start: group.member_start,
                count: u32::from(group.member_count),
                table_len: tables.members.len(),
            })?;

            if group.preamble_bits > group.member_count {
                return Err(IrValidationError::ExtGroupPreambleOverflow {
                    group_id,
                    preamble_bits: group.preamble_bits,
                    member_count: group.member_count,
                });
            }
        }

        // 4. Validate wide integer ranges.
        for (idx, wide) in tables.wide_ranges.iter().enumerate() {
            if wide.lb > wide.ub {
                return Err(IrValidationError::InvalidWideRangeBounds {
                    wide_id: WideRangeId::new(idx as u32),
                });
            }
        }

        // 5. Validate restricted character string alphabets.
        for (idx, alpha) in tables.alphabets.iter().enumerate() {
            let alphabet_id = AlphabetId::new(idx as u32);
            let chars = slice_checked(tables.alphabet_chars, alpha.chars_start, alpha.char_count)
                .ok_or(IrValidationError::AlphabetCharsOutOfBounds {
                alphabet_id,
                start: alpha.chars_start,
                count: alpha.char_count,
                table_len: tables.alphabet_chars.len(),
            })?;

            for (pos, pair) in chars.windows(2).enumerate() {
                if pair[0] >= pair[1] {
                    return Err(IrValidationError::AlphabetCharsUnsorted {
                        alphabet_id,
                        index: pos + 1,
                    });
                }
            }

            let valid_aper_bits = matches!(alpha.aper_bits, 0 | 1 | 2 | 4 | 8 | 16 | 32);
            if !valid_aper_bits || alpha.uper_bits > 32 {
                return Err(IrValidationError::InvalidAlphabetBitWidth {
                    alphabet_id,
                    aper_bits: alpha.aper_bits,
                    uper_bits: alpha.uper_bits,
                });
            }
        }

        // 6. Validate SoA IOC dispatch tables.
        for (idx, set) in tables.ioc.sets.iter().enumerate() {
            let set_id = IocSetId::new(idx as u32);
            let kind = IocDispatchKind::try_from_u8(set.kind).ok_or(
                IrValidationError::InvalidIocDispatchKind {
                    set_id,
                    raw: set.kind,
                },
            )?;

            match kind {
                IocDispatchKind::Empty => {
                    if set.count != 0 {
                        return Err(IrValidationError::EmptyIocNonZeroCount {
                            set_id,
                            count: set.count,
                        });
                    }
                }
                IocDispatchKind::DenseLut => {
                    let types = slice_checked(tables.ioc.types, set.types_start, set.count)
                        .ok_or(IrValidationError::IocSliceOutOfBounds { set_id })?;
                    for &tid in types {
                        if tid.is_valid() {
                            check_type_id(tid, type_count)?;
                        }
                    }
                    if set.criticalities_start != NO_CRITICALITIES
                        && slice_checked(
                            tables.ioc.criticalities,
                            set.criticalities_start,
                            set.count,
                        )
                        .is_none()
                    {
                        return Err(IrValidationError::IocSliceOutOfBounds { set_id });
                    }
                }
                IocDispatchKind::SimdSoaU16 => {
                    let keys =
                        slice_checked(tables.ioc.keys_u16, set.base_or_keys_start, set.count)
                            .ok_or(IrValidationError::IocSliceOutOfBounds { set_id })?;
                    let types = slice_checked(tables.ioc.types, set.types_start, set.count)
                        .ok_or(IrValidationError::IocSliceOutOfBounds { set_id })?;
                    for (pos, pair) in keys.windows(2).enumerate() {
                        if pair[0] >= pair[1] {
                            return Err(IrValidationError::IocKeysUnsorted {
                                set_id,
                                index: pos + 1,
                            });
                        }
                    }
                    for &tid in types {
                        check_type_id(tid, type_count)?;
                    }
                    if set.criticalities_start != NO_CRITICALITIES
                        && slice_checked(
                            tables.ioc.criticalities,
                            set.criticalities_start,
                            set.count,
                        )
                        .is_none()
                    {
                        return Err(IrValidationError::IocSliceOutOfBounds { set_id });
                    }
                }
                IocDispatchKind::SortedI64 => {
                    let keys =
                        slice_checked(tables.ioc.keys_i64, set.base_or_keys_start, set.count)
                            .ok_or(IrValidationError::IocSliceOutOfBounds { set_id })?;
                    let types = slice_checked(tables.ioc.types, set.types_start, set.count)
                        .ok_or(IrValidationError::IocSliceOutOfBounds { set_id })?;
                    for (pos, pair) in keys.windows(2).enumerate() {
                        if pair[0] >= pair[1] {
                            return Err(IrValidationError::IocKeysUnsorted {
                                set_id,
                                index: pos + 1,
                            });
                        }
                    }
                    for &tid in types {
                        check_type_id(tid, type_count)?;
                    }
                    if set.criticalities_start != NO_CRITICALITIES
                        && slice_checked(
                            tables.ioc.criticalities,
                            set.criticalities_start,
                            set.count,
                        )
                        .is_none()
                    {
                        return Err(IrValidationError::IocSliceOutOfBounds { set_id });
                    }
                }
            }
        }

        if !tables.ioc.presences.is_empty() && tables.ioc.presences.len() != tables.ioc.types.len()
        {
            return Err(IrValidationError::IocSliceOutOfBounds {
                set_id: IocSetId::INVALID,
            });
        }
        if !tables.ioc.decl_ranks.is_empty()
            && tables.ioc.decl_ranks.len() != tables.ioc.types.len()
        {
            return Err(IrValidationError::IocSliceOutOfBounds {
                set_id: IocSetId::INVALID,
            });
        }

        // 7. Validate root type IDs.
        for &root in tables.root_types {
            check_type_id(root, type_count)?;
        }

        // 8. Validate optional cold DebugMeta.
        if let Some(debug) = tables.debug {
            let span_count = debug.str_spans.len();
            for (idx, span) in debug.str_spans.iter().enumerate() {
                let str_id = StrId::new(idx as u32);
                let start = span.offset as usize;
                let end = start
                    .checked_add(span.len as usize)
                    .ok_or(IrValidationError::InvalidDebugStrSpan { str_id })?;
                if debug.strings.get(start..end).is_none() {
                    return Err(IrValidationError::InvalidDebugStrSpan { str_id });
                }
            }

            check_debug_name_table(debug.type_names, type_count, span_count)?;
            check_debug_name_table(debug.type_modules, type_count, span_count)?;
            check_debug_name_table(debug.member_names, tables.members.len(), span_count)?;
            check_debug_name_table(debug.enum_names, tables.enum_values.len(), span_count)?;
            check_debug_name_table(debug.ioc_set_names, tables.ioc.sets.len(), span_count)?;
            check_debug_name_table(debug.ioc_key_names, tables.ioc.types.len(), span_count)?;
        }

        Ok(())
    }
}

#[inline]
fn check_type_id(target: TypeId, type_count: usize) -> Result<(), IrValidationError> {
    if !target.is_valid() || target.index() >= type_count {
        Err(IrValidationError::TypeIdOutOfBounds { target, type_count })
    } else {
        Ok(())
    }
}

#[inline]
fn check_slice_bounds(start: u32, count: u32, table_len: usize) -> Result<(), ()> {
    let s = start as usize;
    let end = s.checked_add(count as usize).ok_or(())?;
    if end <= table_len { Ok(()) } else { Err(()) }
}

#[inline]
fn slice_checked<T>(slice: &[T], start: u32, count: u32) -> Option<&[T]> {
    let s = start as usize;
    let end = s.checked_add(count as usize)?;
    slice.get(s..end)
}

fn check_debug_name_table(
    names: &[StrId],
    expected_len: usize,
    span_count: usize,
) -> Result<(), IrValidationError> {
    if !names.is_empty() && names.len() != expected_len {
        return Err(IrValidationError::DebugMetaLengthMismatch {
            expected: expected_len,
            actual: names.len(),
        });
    }
    for &str_id in names {
        if str_id.is_valid() && str_id.index() >= span_count {
            return Err(IrValidationError::DebugStrIdOutOfBounds { str_id, span_count });
        }
    }
    Ok(())
}
