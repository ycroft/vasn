//! Unified `SEQUENCE OF` / `SET OF` optimization decision tree (`BatchBool` -> `BatchConstrainedInt` -> `BatchStruct`).
//!
//! Single authoritative recognizer shared by Table schema emission, Unrolled code emission,
//! Phase 3 scheduling, and `vasn-desktop` optimization diagnostics (zero `SimdOpHint` reads).

use vasn_ir::{IrTables, NO_PAYLOAD, StorageRepr, TypeId, TypeKind, UperRegime};

use crate::codegen::ir_query::{
    IntScalar, int_constrained_bounds, int_scalar_for, resolve_alias, size_bounds_of,
};
use crate::codegen::model::{BoxEdge, DataModel};
use crate::codegen::opt::bit_window::{FusedBitField, analyze_fixed_width_seq};
use crate::codegen::opt::rule_spec::PerRuleSpec;

/// Compiler plan for 6-ISA `bit_bool` batching of `&'a [bool]` or transparent 1-field `bool`
/// wrapper structs (`size_of == 1, align_of == 1`, e.g. LTE `InterFreqBandInfo`).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct BatchBoolPlan {
    /// `true` for `&'a [bool]`, `false` for transparent 1-field `#[repr(C)]` `bool` wrapper struct.
    pub direct_bool: bool,
    /// `SIZE` constraint lower bound.
    pub size_lb: u32,
    /// Upper bound (`u32::MAX` if unbounded).
    pub size_ub: u32,
    /// `true` if the `SIZE` constraint has an extension marker (`...`).
    pub size_extensible: bool,
}

/// Compiler plan for 6-ISA `batch_int` constrained integer list batching (`1..=16` bits).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct BatchIntPlan {
    /// Target Rust element integer scalar (`U8`, `U16`, `I8`, or `I16`).
    pub scalar: IntScalar,
    /// Inclusive element lower bound.
    pub lb: i32,
    /// Inclusive element upper bound.
    pub ub: i32,
    /// `SIZE` constraint lower bound.
    pub size_lb: u32,
    /// Upper bound (`u32::MAX` if unbounded).
    pub size_ub: u32,
    /// Wire bit width per element (`1..=16`).
    pub elem_bits: u8,
    /// `true` if the `SIZE` constraint has an extension marker (`...`).
    pub size_extensible: bool,
    /// `true` when Unrolled codegen emits a direct `decode/encode_batch_constrained_*` call.
    pub unrolled_supported: bool,
}

impl BatchIntPlan {
    /// Returns the Table VM `BatchIntElemKind` discriminant (`0=U8, 1=U16, 2=I8, 3=I16`).
    #[inline]
    pub const fn table_elem_kind(self) -> u8 {
        match self.scalar {
            IntScalar::U8 => 0,
            IntScalar::U16 => 1,
            IntScalar::I8 => 2,
            IntScalar::I16 => 3,
            _ => unreachable!(),
        }
    }

    /// Returns exact unsigned range `ub - lb + 1` as `u32`.
    #[inline]
    pub const fn range_u32(self) -> u32 {
        ((self.ub as i64) - (self.lb as i64) + 1) as u32
    }
}

/// Compiler plan for 2-layer `BatchStruct` SIMD specialization of a `SEQUENCE OF`/`SET OF`
/// whose element type is a fixed-width `1..=64`-bit `SEQUENCE`/`SET` (`CodegenOnly`).
#[derive(Clone, Debug)]
pub struct BatchStructPlan {
    /// Concrete element `SEQUENCE`/`SET` [`TypeId`].
    pub elem_tid: TypeId,
    /// Exact element bit stride (`1..=64`).
    pub stride_bits: u32,
    /// Recursively flattened fixed-width field tree for `elem_tid` (0-based bit offsets).
    pub fields: Vec<FusedBitField>,
    /// `true` when `ub` is unbounded or `>= 2` (passes cold auto-unroll gain gate).
    pub passes_cold_gain_gate: bool,
}

/// Mutually exclusive `SEQUENCE OF` / `SET OF` optimization strategy decided in Phase 2.
#[derive(Clone, Debug)]
pub enum SeqOfOptPlan {
    /// 6-ISA `bit_bool` (`TableDriven`: works in both Table VM and Unrolled without forcing unroll).
    BatchBool(BatchBoolPlan),
    /// 6-ISA `batch_int` (`TableDriven`: works in both Table VM and Unrolled without forcing unroll).
    BatchConstrainedInt(BatchIntPlan),
    /// 2-layer fixed-width struct batching (`CodegenOnly`: requires Unrolled `__from/to_bit_window`).
    BatchStruct(BatchStructPlan),
}

/// Returns `Some(true)` if `elem_concrete` is a direct `BOOLEAN`, `Some(false)` if it is a
/// non-extensible single-mandatory-`BOOLEAN` `SEQUENCE`/`SET` wrapper struct (guaranteed
/// `#[repr(C)]`, `size_of == 1`, `align_of == 1`, e.g. LTE `InterFreqBandInfo`), or `None`.
pub fn is_batch_bool_elem(tables: &IrTables<'_>, elem_concrete: TypeId) -> Option<bool> {
    let edesc = tables.uper_type(elem_concrete)?;
    match edesc.type_kind()? {
        TypeKind::Boolean => Some(true),
        TypeKind::Sequence | TypeKind::Set => {
            if edesc.is_extensible() || edesc.ext_count != 0 || edesc.payload_count != 1 {
                return None;
            }
            let m = tables.members.get(edesc.payload_start as usize)?;
            if m.is_optional() || m.has_default() {
                return None;
            }
            let inner = resolve_alias(tables, m.type_id);
            let inner_desc = tables.uper_type(inner)?;
            if inner_desc.type_kind() == Some(TypeKind::Boolean) {
                Some(false)
            } else {
                None
            }
        }
        _ => None,
    }
}

/// Evaluates the mutually exclusive `SEQUENCE OF` / `SET OF` optimization priority tree for
/// concrete `tid`: `BatchBool` -> `BatchConstrainedInt` -> `BatchStruct`.
pub fn analyze_seq_of_opt(
    tables: &IrTables<'_>,
    model: &DataModel,
    spec: PerRuleSpec,
    tid: TypeId,
) -> Option<SeqOfOptPlan> {
    if !spec.supports_simd_seq_of() {
        return None;
    }
    let desc = tables.uper_type(tid)?;
    if !matches!(desc.type_kind(), Some(TypeKind::SequenceOf | TypeKind::SetOf)) {
        return None;
    }
    if (desc.storage() == Some(StorageRepr::StaticCapVec) && desc.static_cap > 0)
        || model.is_indirect(tid, BoxEdge::SeqOfElem)
    {
        return None;
    }

    let (size_lb, size_ub_opt, size_extensible) = size_bounds_of(tables, tid);
    if size_ub_opt == Some(u32::MAX) {
        return None;
    }
    let size_ub = size_ub_opt.unwrap_or(u32::MAX);
    let elem_tid = resolve_alias(tables, TypeId::new(desc.payload_start));

    // Priority 1: 6-ISA `BatchBool` (`&'a [bool]` & transparent 1-field `bool` wrapper structs).
    if let Some(direct_bool) = is_batch_bool_elem(tables, elem_tid) {
        return Some(SeqOfOptPlan::BatchBool(BatchBoolPlan {
            direct_bool,
            size_lb,
            size_ub,
            size_extensible,
        }));
    }

    // Priority 2: 6-ISA `BatchConstrainedInt` (`1..=16`-bit constrained integer elements).
    if let Some(edesc) = tables.uper_type(elem_tid) {
        if edesc.type_kind() == Some(TypeKind::Integer)
            && !edesc.is_extensible()
            && edesc.payload_start == NO_PAYLOAD
            && edesc.regime() == Some(UperRegime::ConstrainedBitField)
            && (1..=16).contains(&edesc.bit_width)
        {
            let scalar = int_scalar_for(tables, elem_tid);
            if matches!(
                scalar,
                IntScalar::U8 | IntScalar::U16 | IntScalar::I8 | IntScalar::I16
            ) {
                if let Some((elb128, eub128)) = int_constrained_bounds(tables, elem_tid) {
                    if let (Ok(lb), Ok(ub)) = (i32::try_from(elb128), i32::try_from(eub128)) {
                        let range = (ub as i64) - (lb as i64) + 1;
                        let range_ok = match scalar {
                            IntScalar::U8 | IntScalar::I8 => (1..=256).contains(&range),
                            IntScalar::U16 | IntScalar::I16 => (1..=65536).contains(&range),
                            _ => false,
                        };
                        if range_ok {
                            return Some(SeqOfOptPlan::BatchConstrainedInt(BatchIntPlan {
                                scalar,
                                lb,
                                ub,
                                size_lb,
                                size_ub,
                                elem_bits: edesc.bit_width,
                                size_extensible,
                                unrolled_supported: spec.supports_unrolled_batch_int_scalar(scalar),
                            }));
                        }
                    }
                }
            }
        }
    }

    // Priority 3: 2-layer `BatchStruct` (`1..=64`-bit fixed-width `SEQUENCE`/`SET` elements).
    if size_ub_opt == Some(0) {
        return None;
    }
    let (fields, stride_bits) = analyze_fixed_width_seq(tables, model, spec, elem_tid, 0)?;
    if !(1..=64).contains(&stride_bits) {
        return None;
    }
    Some(SeqOfOptPlan::BatchStruct(BatchStructPlan {
        elem_tid,
        stride_bits,
        fields,
        passes_cold_gain_gate: size_ub_opt.is_none_or(|u| u >= 2),
    }))
}
