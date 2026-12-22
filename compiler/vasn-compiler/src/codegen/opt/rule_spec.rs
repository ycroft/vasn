//! Compile-time PER encoding rule capability specification (`PerRuleSpec`).
//!
//! Parameterizes APER vs UPER wire-rule differences during Phase 2 ([`crate::codegen::opt`])
//! so optimization recognition is written once and stays symmetric across encoding rules, while
//! preserving strict APER/UPER physical isolation in generated code and runtime crates
//! (`AGENTS.md §1`).

use vasn_ir::{AperRegime, IrTables, MemberEntry, NO_PAYLOAD, TypeFlags, TypeId, TypeKind, UperRegime};

use crate::codegen::ir_query::{
    IntScalar, int_constrained_bounds, int_scalar_for, is_inline_bit_string,
    non_ext_enum_repr_bits, resolve_alias,
};
use crate::codegen::profile::CodegenRule;

/// Target-independent storage kind for a Table-mode `BitWindowSlot`.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum TableBitWindowSlotKind {
    /// 1-byte Rust `bool` field.
    Bool,
    /// 1-byte Rust `u8` (or `#[repr(u8)]` non-extensible enum) field.
    U8,
    /// 2-byte Rust `u16` (or `#[repr(u16)]` non-extensible enum) field.
    U16,
    /// 4-byte Rust `u32` field.
    U32,
    /// 8-byte Rust `u64` field.
    U64,
    /// 1-byte Rust `i8` field.
    I8,
    /// 2-byte Rust `i16` field.
    I16,
    /// 4-byte Rust `i32` field.
    I32,
    /// 8-byte Rust `i64` field.
    I64,
}

impl TableBitWindowSlotKind {
    /// Returns the Rust runtime enum path (`BitWindowSlotKind::*`).
    #[inline]
    pub const fn as_rust_expr(self) -> &'static str {
        match self {
            Self::Bool => "BitWindowSlotKind::Bool",
            Self::U8 => "BitWindowSlotKind::U8",
            Self::U16 => "BitWindowSlotKind::U16",
            Self::U32 => "BitWindowSlotKind::U32",
            Self::U64 => "BitWindowSlotKind::U64",
            Self::I8 => "BitWindowSlotKind::I8",
            Self::I16 => "BitWindowSlotKind::I16",
            Self::I32 => "BitWindowSlotKind::I32",
            Self::I64 => "BitWindowSlotKind::I64",
        }
    }
}

/// Metadata for one mandatory unaligned scalar slot inside a Table-mode `BitWindowRun`.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct TableBitWindowSlotSpec {
    /// Inclusive lower bound added to the extracted unsigned offset (`0` for `BOOLEAN`/`ENUMERATED`/`BIT STRING`).
    pub lb: i32,
    /// Maximum legal raw unsigned offset (`range - 1`, or `0` when unchecked).
    pub max_raw: u32,
    /// Exact wire bit width (`0..=64`).
    pub bit_width: u8,
    /// Target Rust scalar storage kind.
    pub slot_kind: TableBitWindowSlotKind,
    /// `true` when non-power-of-two range validation (`raw <= max_raw`) is required.
    pub check_range: bool,
    /// `true` when the slot represents a non-extensible `ENUMERATED` discriminant (range failure
    /// reports `CodecError::InvalidEnumIndex` instead of `CodecError::InvalidConstraint`).
    pub is_enum: bool,
}

impl TableBitWindowSlotSpec {
    /// Returns the Rust runtime flags expression (`BitWindowSlotFlags::*`).
    #[inline]
    pub const fn flags_rust_expr(self) -> &'static str {
        match (self.check_range, self.is_enum) {
            (true, true) => "BitWindowSlotFlags::CHECK_RANGE | BitWindowSlotFlags::IS_ENUM",
            (true, false) => "BitWindowSlotFlags::CHECK_RANGE",
            (false, true) => "BitWindowSlotFlags::IS_ENUM",
            (false, false) => "BitWindowSlotFlags::NONE",
        }
    }
}

/// Compile-time PER encoding rule capability table.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct PerRuleSpec {
    /// Target PER variant (`CodegenRule::Aper` or `CodegenRule::Uper`).
    pub rule: CodegenRule,
}

impl PerRuleSpec {
    /// Creates a [`PerRuleSpec`] for `rule`.
    #[inline]
    pub const fn new(rule: CodegenRule) -> Self {
        Self { rule }
    }

    /// Returns `Some(opt_count + 1)` if `SEQUENCE` `ext_bit + preamble` (`1..=63` optional bits)
    /// can be fused into a single `read_bits`/`write_bits` call (symmetric across APER and UPER).
    #[inline]
    pub const fn seq_header_fusion_bits(self, extensible: bool, opt_count: usize) -> Option<u32> {
        if !extensible || opt_count == 0 || opt_count > 63 {
            return None;
        }
        Some((opt_count + 1) as u32)
    }

    /// Returns `Some(idx_bits + 1)` if an extensible `CHOICE` root encode can fuse
    /// `ext_bit(0) + root_idx` into a single `writer.write_bits(offset, total_bits)`.
    ///
    /// - APER (`X.691 §11.5.7.1`): unaligned bit-field holds for `root_cnt in 2..=255` (`>= 256`
    ///   requires octet alignment before the choice index).
    /// - UPER (`X.691 §11.5.6`): unaligned bit-field holds for any `root_cnt >= 2` whose fused
    ///   width `idx_bits + 1 <= 64`.
    #[inline]
    pub const fn choice_header_fusion_bits(self, extensible: bool, root_cnt: usize) -> Option<u32> {
        if !extensible || root_cnt < 2 {
            return None;
        }
        let idx_bits = 64 - ((root_cnt as u64) - 1).leading_zeros();
        match self.rule {
            CodegenRule::Aper => {
                if root_cnt <= 255 {
                    Some(idx_bits + 1)
                } else {
                    None
                }
            }
            CodegenRule::Uper => {
                if idx_bits < 64 {
                    Some(idx_bits + 1)
                } else {
                    None
                }
            }
        }
    }

    /// Returns `true` if `self.rule` supports `BatchBool`, `BatchConstrainedInt`, and `BatchStruct`
    /// SIMD list optimizations.
    #[inline]
    pub const fn supports_simd_seq_of(self) -> bool {
        matches!(self.rule, CodegenRule::Uper)
    }

    /// Returns `true` if `BatchConstrainedInt` with `scalar` is emitted via 6-ISA batch runtime
    /// calls on Unrolled paths (`u8`, `u16`, `i8`, and `i16` in UPER).
    #[inline]
    pub const fn supports_unrolled_batch_int_scalar(self, scalar: IntScalar) -> bool {
        matches!(self.rule, CodegenRule::Uper)
            && matches!(
                scalar,
                IntScalar::U8 | IntScalar::U16 | IntScalar::I8 | IntScalar::I16
            )
    }

    /// Checks whether a mandatory non-extension root member is an unaligned fixed-width scalar
    /// (`1..=64` bits) eligible for `FixedBitWindow` fusion.
    pub fn fixed_scalar_bit_width(
        self,
        tables: &IrTables<'_>,
        m: &MemberEntry,
    ) -> Option<(TypeId, u32)> {
        if m.has_preamble_bit() || m.is_extension() {
            return None;
        }
        let concrete = resolve_alias(tables, m.type_id);
        match self.rule {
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

    /// Checks whether a mandatory, non-indirect field qualifies as a Table-mode `BitWindowSlot`
    /// (`1..=64`-bit unaligned scalar whose bounds fit `BitWindowSlot`'s `i32 lb` / `u32 max_raw`).
    pub fn table_bit_window_slot(
        self,
        tables: &IrTables<'_>,
        field_tid: TypeId,
    ) -> Option<TableBitWindowSlotSpec> {
        let concrete = resolve_alias(tables, field_tid);
        match self.rule {
            CodegenRule::Aper => {
                let d = tables.aper_type(concrete)?;
                if d.is_extensible()
                    || TypeFlags::has(d.flags, TypeFlags::ALIGN_BEFORE)
                    || TypeFlags::has(d.flags, TypeFlags::ALIGN_PAYLOAD)
                {
                    return None;
                }
                match d.type_kind()? {
                    TypeKind::Boolean => Some(TableBitWindowSlotSpec {
                        lb: 0,
                        max_raw: 1,
                        bit_width: 1,
                        slot_kind: TableBitWindowSlotKind::Bool,
                        check_range: false,
                        is_enum: false,
                    }),
                    TypeKind::Integer => {
                        if d.regime() != Some(AperRegime::ConstrainedBitField)
                            || !(1..=8).contains(&d.bit_width)
                            || d.payload_start != NO_PAYLOAD
                        {
                            return None;
                        }
                        let (lb128, ub128) = int_constrained_bounds(tables, concrete)?;
                        let lb = i32::try_from(lb128).ok()?;
                        let range = ub128.checked_sub(lb128)?.checked_add(1)?;
                        if range < 2 {
                            return None;
                        }
                        let w = d.bit_width;
                        let domain = 1u128 << w;
                        let max_raw = u32::try_from(range - 1).ok()?;
                        let check_range = (range as u128) < domain;
                        let slot_kind = int_scalar_to_slot_kind(int_scalar_for(tables, concrete))?;
                        Some(TableBitWindowSlotSpec {
                            lb,
                            max_raw,
                            bit_width: w,
                            slot_kind,
                            check_range,
                            is_enum: false,
                        })
                    }
                    TypeKind::Enumerated => {
                        if d.regime() != Some(AperRegime::ConstrainedBitField)
                            || !(1..=8).contains(&d.bit_width)
                            || d.payload_count < 2
                        {
                            return None;
                        }
                        let w = d.bit_width;
                        let domain = 1u32 << w;
                        let root_cnt = u32::from(d.payload_count);
                        let max_raw = root_cnt - 1;
                        let check_range = root_cnt < domain;
                        let slot_kind = enum_bits_to_slot_kind(non_ext_enum_repr_bits(root_cnt as usize));
                        Some(TableBitWindowSlotSpec {
                            lb: 0,
                            max_raw,
                            bit_width: w,
                            slot_kind,
                            check_range,
                            is_enum: true,
                        })
                    }
                    TypeKind::BitString => {
                        let bits = is_inline_bit_string(tables, concrete)?;
                        if !(1..=16).contains(&bits) {
                            return None;
                        }
                        let slot_kind = if bits <= 8 {
                            TableBitWindowSlotKind::U8
                        } else {
                            TableBitWindowSlotKind::U16
                        };
                        Some(TableBitWindowSlotSpec {
                            lb: 0,
                            max_raw: ((1u64 << bits) - 1) as u32,
                            bit_width: bits as u8,
                            slot_kind,
                            check_range: false,
                            is_enum: false,
                        })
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
                    TypeKind::Boolean => Some(TableBitWindowSlotSpec {
                        lb: 0,
                        max_raw: 1,
                        bit_width: 1,
                        slot_kind: TableBitWindowSlotKind::Bool,
                        check_range: false,
                        is_enum: false,
                    }),
                    TypeKind::Integer => {
                        if d.regime() != Some(UperRegime::ConstrainedBitField)
                            || !(1..=64).contains(&d.bit_width)
                            || d.payload_start != NO_PAYLOAD
                        {
                            return None;
                        }
                        let (lb128, ub128) = int_constrained_bounds(tables, concrete)?;
                        let lb = i32::try_from(lb128).ok()?;
                        let range = ub128.checked_sub(lb128)?.checked_add(1)?;
                        if range < 2 {
                            return None;
                        }
                        let w = d.bit_width;
                        let domain = 1u128 << w;
                        let max_raw_u128 = (range - 1) as u128;
                        let (check_range, max_raw) = if (range as u128) < domain {
                            let mr = u32::try_from(max_raw_u128).ok()?;
                            (true, mr)
                        } else {
                            let mr = if max_raw_u128 > u32::MAX as u128 {
                                u32::MAX
                            } else {
                                max_raw_u128 as u32
                            };
                            (false, mr)
                        };
                        let slot_kind = int_scalar_to_slot_kind(int_scalar_for(tables, concrete))?;
                        Some(TableBitWindowSlotSpec {
                            lb,
                            max_raw,
                            bit_width: w,
                            slot_kind,
                            check_range,
                            is_enum: false,
                        })
                    }
                    TypeKind::Enumerated => {
                        if d.regime() != Some(UperRegime::ConstrainedBitField)
                            || !(1..=32).contains(&d.bit_width)
                            || d.payload_count < 2
                        {
                            return None;
                        }
                        let w = d.bit_width;
                        let domain = 1u64 << w;
                        let root_cnt = u64::from(d.payload_count);
                        let max_raw = (root_cnt - 1) as u32;
                        let check_range = root_cnt < domain;
                        let slot_kind =
                            enum_bits_to_slot_kind(non_ext_enum_repr_bits(root_cnt as usize));
                        Some(TableBitWindowSlotSpec {
                            lb: 0,
                            max_raw,
                            bit_width: w,
                            slot_kind,
                            check_range,
                            is_enum: true,
                        })
                    }
                    TypeKind::BitString => {
                        let bits = is_inline_bit_string(tables, concrete)?;
                        if !(1..=64).contains(&bits) {
                            return None;
                        }
                        let slot_kind = if bits <= 8 {
                            TableBitWindowSlotKind::U8
                        } else if bits <= 16 {
                            TableBitWindowSlotKind::U16
                        } else if bits <= 32 {
                            TableBitWindowSlotKind::U32
                        } else {
                            TableBitWindowSlotKind::U64
                        };
                        let max_raw = if bits >= 32 {
                            u32::MAX
                        } else {
                            ((1u64 << bits) - 1) as u32
                        };
                        Some(TableBitWindowSlotSpec {
                            lb: 0,
                            max_raw,
                            bit_width: bits as u8,
                            slot_kind,
                            check_range: false,
                            is_enum: false,
                        })
                    }
                    _ => None,
                }
            }
        }
    }
}

#[inline]
const fn int_scalar_to_slot_kind(scalar: IntScalar) -> Option<TableBitWindowSlotKind> {
    match scalar {
        IntScalar::U8 => Some(TableBitWindowSlotKind::U8),
        IntScalar::U16 => Some(TableBitWindowSlotKind::U16),
        IntScalar::U32 => Some(TableBitWindowSlotKind::U32),
        IntScalar::U64 => Some(TableBitWindowSlotKind::U64),
        IntScalar::I8 => Some(TableBitWindowSlotKind::I8),
        IntScalar::I16 => Some(TableBitWindowSlotKind::I16),
        IntScalar::I32 => Some(TableBitWindowSlotKind::I32),
        IntScalar::I64 => Some(TableBitWindowSlotKind::I64),
        IntScalar::I128 => None,
    }
}

#[inline]
const fn enum_bits_to_slot_kind(bits: u8) -> TableBitWindowSlotKind {
    match bits {
        8 => TableBitWindowSlotKind::U8,
        16 => TableBitWindowSlotKind::U16,
        _ => TableBitWindowSlotKind::U32,
    }
}
