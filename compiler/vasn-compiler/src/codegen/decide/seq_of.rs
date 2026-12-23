//! Mutually exclusive `SEQUENCE OF` / `SET OF` optimization priority tree (`BatchBool` >
//! `BatchConstrainedInt` > `BatchStruct` > `Standard`), orthogonal to parent `ExecTier`.

use std::collections::BTreeSet;

use vasn_ir::{TypeId, TypeKind};

use crate::codegen::decide::bit_window::{FusedBitField, analyze_fixed_width_seq};
use crate::codegen::decide::cost_model::CostModel;
use crate::codegen::ir_view::{IntScalar, RuleIrView};
use crate::codegen::model::{DataModel, EdgeStorage, LogicalType, SeqOfModel};

/// Compiler plan for 6-ISA `bit_bool` batching of `&'a [bool]` or transparent 1-field `bool`
/// wrapper structs (`size_of == 1, align_of == 1`).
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
/// whose element type is a fixed-width `1..=64`-bit `SEQUENCE`/`SET`.
#[derive(Clone, Debug, PartialEq, Eq)]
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

impl BatchStructPlan {
    /// Collects all types that must atomically promote to `Unrolled` alongside `anchor`.
    pub(crate) fn required_unroll(&self, anchor: TypeId) -> Vec<TypeId> {
        let mut required = vec![anchor, self.elem_tid];
        let mut seen = BTreeSet::from([anchor, self.elem_tid]);
        let mut nested = Vec::new();
        for f in &self.fields {
            f.collect_nested_seqs(&mut nested);
        }
        for child_tid in nested {
            if seen.insert(child_tid) {
                required.push(child_tid);
            }
        }
        required
    }
}

/// Recognized `SEQUENCE OF`/`SET OF` optimization candidate before Phase 2 tier gating.
#[derive(Clone, Debug)]
pub(crate) enum SeqOfCandidate {
    Bool(BatchBoolPlan),
    Int(BatchIntPlan),
    Struct(BatchStructPlan),
}

/// Final activated `SEQUENCE OF`/`SET OF` strategy decided in Phase 2 (orthogonal to parent
/// `ExecTier`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SeqOfDecision {
    /// 6-ISA `bit_bool` (`TableDriven`: works in both Table VM and Unrolled without forcing unroll).
    BatchBool(BatchBoolPlan),
    /// 6-ISA `batch_int` (`TableDriven`: works in both Table VM and Unrolled without forcing unroll).
    BatchInt(BatchIntPlan),
    /// Activated 2-layer fixed-width struct batching (paired with `emit_bit_window_methods` on `elem_tid`).
    BatchStruct(BatchStructPlan),
    /// Ordinary list (Phase 3 lowers to `SeqOfTableStruct` when element is in Table VM, or generic loop).
    Standard,
}

/// Returns `Some(true)` if `elem_concrete` is a direct `BOOLEAN`, `Some(false)` if it is a
/// non-extensible single-mandatory-`BOOLEAN` `SEQUENCE`/`SET` wrapper struct, or `None`.
pub fn is_batch_bool_elem(
    model: &DataModel,
    ir: &RuleIrView<'_>,
    elem_concrete: TypeId,
) -> Option<bool> {
    match model.logical_type(elem_concrete)? {
        LogicalType::Leaf(TypeKind::Boolean) => Some(true),
        LogicalType::Struct(s) => {
            if s.extensible || !s.ext_items.is_empty() || s.root_fields.len() != 1 {
                return None;
            }
            let f0 = &s.root_fields[0];
            if f0.is_optional || f0.has_default {
                return None;
            }
            if ir.type_kind(f0.concrete_tid) == Some(TypeKind::Boolean) {
                Some(false)
            } else {
                None
            }
        }
        _ => None,
    }
}

/// Evaluates the strict priority tree `BatchBool` (P1) > `BatchInt` (P2) > `BatchStruct` (P3)
/// over `so`.
pub(crate) fn analyze_seq_of_candidate(
    model: &DataModel,
    ir: &RuleIrView<'_>,
    cost: &CostModel,
    so: &SeqOfModel,
) -> Option<SeqOfCandidate> {
    if !ir.supports_simd_seq_of() {
        return None;
    }
    if so.static_cap > 0 || so.elem_storage != EdgeStorage::Inline {
        return None;
    }
    if so.size_ub == Some(u32::MAX) {
        return None;
    }
    let size_ub = so.size_ub.unwrap_or(u32::MAX);

    // Priority 1: 6-ISA `BatchBool`.
    if let Some(direct_bool) = is_batch_bool_elem(model, ir, so.elem_concrete) {
        return Some(SeqOfCandidate::Bool(BatchBoolPlan {
            direct_bool,
            size_lb: so.size_lb,
            size_ub,
            size_extensible: so.size_extensible,
        }));
    }

    // Priority 2: 6-ISA `BatchConstrainedInt` (`1..=16`-bit constrained integers).
    if let Some((scalar, lb, ub, elem_bits)) = ir.uper_batch_int_elem(so.elem_concrete) {
        return Some(SeqOfCandidate::Int(BatchIntPlan {
            scalar,
            lb,
            ub,
            size_lb: so.size_lb,
            size_ub,
            elem_bits,
            size_extensible: so.size_extensible,
        }));
    }

    // Priority 3: 2-layer `BatchStruct` (`1..=64`-bit fixed-width `SEQUENCE`/`SET` elements).
    if so.size_ub == Some(0) {
        return None;
    }
    let (fields, stride_bits) =
        analyze_fixed_width_seq(model, ir, cost, so.elem_concrete, 0)?;
    if !(1..=64).contains(&stride_bits) {
        return None;
    }
    Some(SeqOfCandidate::Struct(BatchStructPlan {
        elem_tid: so.elem_concrete,
        stride_bits,
        fields,
        passes_cold_gain_gate: so.size_ub.is_none_or(|u| u >= 2),
    }))
}
