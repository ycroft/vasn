//! Coarse-grained lowered codec plans for every nominal `impl` block (`lower/unrolled_plan.rs`).
//!
//! Computes:
//! - Partitioned root segment streams (`SeqRootSegment::{FusedBitWindow, SparsePreamble, SingleMember}`)
//!   so Phase 4 never re-parses or re-indexes `fused_runs` / `sparse_preambles`;
//! - Internal codec dependency closure (`collect_internal_codec_deps`) so Phase 4 simply iterates
//!   `lowered.emitted_impls` in order with zero scheduling or visibility logic.

use std::collections::{BTreeMap, BTreeSet};

use vasn_ir::TypeId;

use crate::codegen::decide::{
    CodecDecisions, ExecTier, FusedBitField, FusedBitRun, InlineHint, SparsePreambleRun,
};
use crate::codegen::ir_view::RuleIrView;
use crate::codegen::lower::custom_ops::mark_internal_codec_dep;
use crate::codegen::lower::table_image::TableImage;
use crate::codegen::model::{DataModel, LogicalType, StructModel};

/// One contiguous segment of a `SEQUENCE`/`SET` root member loop for Phase 4 emission.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SeqRootSegment {
    /// Fused mandatory `FixedBitWindow` run (`2..=64` bits, 1..4 layers).
    FusedBitWindow(FusedBitRun),
    /// Contiguous `>= 8` optional/default root member sparse preamble jump run.
    SparsePreamble(SparsePreambleRun),
    /// Ordinary single root member at `member_offset`.
    SingleMember(usize),
}

/// Lowered plan for an Unrolled or ColdGen `SEQUENCE`/`SET` codec.
#[derive(Clone, Debug)]
pub struct UnrolledSeqPlan {
    /// Pre-segmented root member emission schedule.
    pub segments: Vec<SeqRootSegment>,
    /// Root member offsets carrying a preamble presence bit (`has_preamble_bit`).
    pub opt_root_offsets: Vec<usize>,
    /// Fused `ext_bit + preamble` bit width (`2..=64`), if active.
    pub header_fusion_bits: Option<u32>,
    /// `true` if extension decode/encode is outlined into `#[cold] #[inline(never)]`.
    pub outline_extensions: bool,
    /// Decided decode inline attribute.
    pub decode_inline: InlineHint,
    /// Decided encode inline attribute.
    pub encode_inline: InlineHint,
    /// `true` if `tid` participates in a runtime recursion cycle.
    pub is_recursive: bool,
    /// UPER SROA wrapper delegation field offset (`Some(0)`), if active.
    pub sroa_delegate_field: Option<usize>,
    /// Orthogonal `BatchStruct` element window helper capability `(stride_bits, fields)`.
    pub emit_bit_window_methods: Option<(u32, Vec<FusedBitField>)>,
}

/// Lowered codec dispatch plan for a `SEQUENCE`/`SET`.
#[derive(Clone, Debug)]
pub enum StructCodecPlan {
    /// 1-line delegation to `{APER,UPER}_TABLE_SCHEMA.structs[struct_idx]`.
    TableVm {
        /// Index into `TableImage::structs`.
        struct_idx: u32,
        /// `true` if `tid` participates in a runtime recursion cycle.
        is_recursive: bool,
        /// Wrapper inline attribute (`Never` for roots/recursive, `Normal` otherwise).
        wrapper_inline: InlineHint,
        /// Orthogonal `BatchStruct` element window helper capability (if ever attached).
        emit_bit_window_methods: Option<(u32, Vec<FusedBitField>)>,
    },
    /// Specialized per-type generated `SEQUENCE`/`SET` codec (Unrolled or ColdGen).
    Unrolled(UnrolledSeqPlan),
}

/// Lowered plan for an Unrolled or ColdGen `CHOICE` codec.
#[derive(Clone, Debug)]
pub struct UnrolledChoicePlan {
    /// Fused `ext_bit(0) + root_idx` encode bit width, if active.
    pub header_fusion_bits: Option<u32>,
    /// `true` if extension decode/encode is outlined into `#[cold] #[inline(never)]`.
    pub outline_extensions: bool,
    /// Decided decode inline attribute.
    pub decode_inline: InlineHint,
    /// Decided encode inline attribute.
    pub encode_inline: InlineHint,
    /// `true` if `tid` participates in a runtime recursion cycle.
    pub is_recursive: bool,
    /// UPER SROA pure-register root arm offsets triggering split `encode_pdu` / `__encode_pdu_slow`.
    pub sroa_split_arms: Option<Vec<usize>>,
}

/// Lowered codec dispatch plan for a `CHOICE`.
#[derive(Clone, Debug)]
pub enum ChoiceCodecPlan {
    /// 1-line delegation to `{APER,UPER}_TABLE_SCHEMA.choices[choice_idx]`.
    TableVm {
        /// Index into `TableImage::choices`.
        choice_idx: u32,
        /// Wrapper inline attribute.
        wrapper_inline: InlineHint,
    },
    /// Specialized per-type generated `CHOICE` codec (Unrolled or ColdGen).
    Unrolled(UnrolledChoicePlan),
}

/// Lowered codec plan for an `ENUMERATED` type.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct EnumCodecPlan {
    /// `true` if non-extensible single-variant 0-bit constant shortcut applies.
    pub is_unit_enum: bool,
    /// Decided decode inline attribute.
    pub decode_inline: InlineHint,
    /// Decided encode inline attribute.
    pub encode_inline: InlineHint,
}

/// Lowered codec plan for an unrolled keyed `OpenType` enum (`__decode_with_key_into`/`encode_with_key`).
#[derive(Clone, Debug)]
pub struct OpenTypeCodecPlan {
    /// Decided decode inline attribute.
    pub decode_inline: InlineHint,
    /// Decided encode inline attribute.
    pub encode_inline: InlineHint,
    /// `true` if APER decode uses `decode_open_type_reader` instead of `_outlined` (HOT path).
    pub use_inline_reader: bool,
    /// IOC keys using `encode_open_type_predicted_in_place` instead of `_dyn`.
    pub in_place_arms: BTreeSet<i64>,
}

/// Target APER Flat-IE engine pool for a [`FlatTableCodecPlan`].
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum FlatTableKind {
    /// `APER_TABLE_SCHEMA.flat_ie.containers[idx]`
    Container(u32),
    /// `APER_TABLE_SCHEMA.flat_ie.choices[idx]`
    ChoiceExt(u32),
    /// `APER_TABLE_SCHEMA.flat_ie.pdu_envelopes[idx]`
    PduEnvelope(u32),
}

/// Lowered codec plan for an APER flattened ProtocolIE nominal struct/enum.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct FlatTableCodecPlan {
    /// Target flat-IE pool and descriptor index.
    pub kind: FlatTableKind,
    /// Wrapper inline attribute (`Never` for roots/recursive, `Normal` otherwise).
    pub wrapper_inline: InlineHint,
}

/// Exhaustive lowered `impl` block kind rendered by Phase 4 in exact order.
#[derive(Clone, Debug)]
pub enum EmittedImplKind {
    /// `ENUMERATED` codec.
    Enum(EnumCodecPlan),
    /// `SEQUENCE` / `SET` codec (Table VM wrapper or Unrolled/ColdGen body).
    Struct(StructCodecPlan),
    /// `CHOICE` codec (Table VM wrapper or Unrolled/ColdGen body).
    Choice(ChoiceCodecPlan),
    /// Unrolled keyed `OpenType` codec (`__decode_with_key_into` / `encode_with_key`).
    KeyedOpenType(OpenTypeCodecPlan),
    /// APER flattened ProtocolIE Table wrapper (`Container`, `ChoiceExt`, or `PduEnvelope`).
    FlatTable(FlatTableCodecPlan),
}

/// One nominal `impl` block to emit in Phase 4, already filtered by API export & dep closure.
#[derive(Clone, Debug)]
pub struct EmittedImpl {
    /// Nominal `TypeId`.
    pub tid: TypeId,
    /// `true` if `pub fn decode/encode/decode_pdu/encode_pdu` APIs are exported.
    pub export_pub: bool,
    /// Lowered plan payload.
    pub kind: EmittedImplKind,
}

/// Builds the complete ordered list of [`EmittedImpl`]s for Phase 4.
pub(crate) fn build_emitted_impls(
    model: &DataModel,
    ir: &RuleIrView<'_>,
    decisions: &CodecDecisions,
    image: &TableImage,
    custom_deps: &BTreeSet<TypeId>,
) -> Vec<EmittedImpl> {
    let needed_internal = if decisions.api_allowlist.is_some() {
        collect_internal_codec_deps(model, ir, decisions, custom_deps)
    } else {
        BTreeSet::new()
    };

    let mut impls = Vec::new();
    for (tid, ltype) in model.active_types() {
        let Some(dec) = decisions.decision(tid) else {
            continue;
        };
        let export_pub = decisions.is_api_exported(tid);
        let emit_codec = export_pub || needed_internal.contains(&tid);

        match ltype {
            LogicalType::FlatIeContainer(_) if emit_codec => {
                if let Some(&idx) = image.flat_container_indices.get(&tid) {
                    impls.push(EmittedImpl {
                        tid,
                        export_pub,
                        kind: EmittedImplKind::FlatTable(FlatTableCodecPlan {
                            kind: FlatTableKind::Container(idx),
                            wrapper_inline: dec.decode_inline,
                        }),
                    });
                }
            }
            LogicalType::FlatChoiceExt(_) if emit_codec => {
                if let Some(&idx) = image.flat_choice_ext_indices.get(&tid) {
                    impls.push(EmittedImpl {
                        tid,
                        export_pub,
                        kind: EmittedImplKind::FlatTable(FlatTableCodecPlan {
                            kind: FlatTableKind::ChoiceExt(idx),
                            wrapper_inline: dec.decode_inline,
                        }),
                    });
                }
            }
            LogicalType::FlatPduEnvelope(_) if emit_codec => {
                if let Some(&idx) = image.flat_pdu_env_indices.get(&tid) {
                    impls.push(EmittedImpl {
                        tid,
                        export_pub,
                        kind: EmittedImplKind::FlatTable(FlatTableCodecPlan {
                            kind: FlatTableKind::PduEnvelope(idx),
                            wrapper_inline: dec.decode_inline,
                        }),
                    });
                }
            }
            LogicalType::Enum(_) if emit_codec => {
                impls.push(EmittedImpl {
                    tid,
                    export_pub,
                    kind: EmittedImplKind::Enum(EnumCodecPlan {
                        is_unit_enum: dec.is_unit_enum,
                        decode_inline: dec.decode_inline,
                        encode_inline: dec.encode_inline,
                    }),
                });
            }
            LogicalType::Struct(s) if emit_codec => {
                let plan = if let Some(&struct_idx) = image.struct_indices.get(&tid) {
                    StructCodecPlan::TableVm {
                        struct_idx,
                        is_recursive: model.is_recursive(tid),
                        wrapper_inline: dec.decode_inline,
                        emit_bit_window_methods: dec.emit_bit_window_methods.clone(),
                    }
                } else {
                    StructCodecPlan::Unrolled(build_unrolled_seq_plan(model, tid, s, dec))
                };
                impls.push(EmittedImpl {
                    tid,
                    export_pub,
                    kind: EmittedImplKind::Struct(plan),
                });
            }
            LogicalType::Choice(_) if emit_codec => {
                let plan = if let Some(&choice_idx) = image.choice_indices.get(&tid) {
                    ChoiceCodecPlan::TableVm {
                        choice_idx,
                        wrapper_inline: dec.decode_inline,
                    }
                } else {
                    ChoiceCodecPlan::Unrolled(UnrolledChoicePlan {
                        header_fusion_bits: dec.header_fusion_bits,
                        outline_extensions: dec.outline_extensions,
                        decode_inline: dec.decode_inline,
                        encode_inline: dec.encode_inline,
                        is_recursive: model.is_recursive(tid),
                        sroa_split_arms: dec.sroa_split_arms.clone(),
                    })
                };
                impls.push(EmittedImpl {
                    tid,
                    export_pub,
                    kind: EmittedImplKind::Choice(plan),
                });
            }
            LogicalType::KeyedOpenType(_) if decisions.needs_unrolled_open_type_codec(tid) => {
                impls.push(EmittedImpl {
                    tid,
                    export_pub,
                    kind: EmittedImplKind::KeyedOpenType(OpenTypeCodecPlan {
                        decode_inline: dec.decode_inline,
                        encode_inline: dec.encode_inline,
                        use_inline_reader: dec.reasons.is_hot(),
                        in_place_arms: dec.open_type_in_place_arms.clone(),
                    }),
                });
            }
            _ => {}
        }
    }

    impls
}

fn build_unrolled_seq_plan(
    model: &DataModel,
    tid: TypeId,
    s: &StructModel,
    dec: &crate::codegen::decide::TypeDecision,
) -> UnrolledSeqPlan {
    let fused_by_start: BTreeMap<usize, &FusedBitRun> = dec
        .fused_bit_windows
        .iter()
        .map(|r| (r.member_start, r))
        .collect();
    let sparse_by_start: BTreeMap<usize, &SparsePreambleRun> = dec
        .sparse_preambles
        .iter()
        .map(|r| (r.member_start, r))
        .collect();

    let root_cnt = s.root_fields.len();
    let mut segments = Vec::with_capacity(root_cnt);
    let mut offset = 0usize;
    while offset < root_cnt {
        if let Some(&run) = fused_by_start.get(&offset) {
            segments.push(SeqRootSegment::FusedBitWindow(run.clone()));
            offset += run.member_count();
        } else if let Some(&srun) = sparse_by_start.get(&offset) {
            segments.push(SeqRootSegment::SparsePreamble(srun.clone()));
            offset += srun.member_count;
        } else {
            segments.push(SeqRootSegment::SingleMember(offset));
            offset += 1;
        }
    }

    let opt_root_offsets: Vec<usize> = s
        .root_fields
        .iter()
        .filter(|f| f.has_preamble_bit)
        .map(|f| f.member_offset)
        .collect();

    UnrolledSeqPlan {
        segments,
        opt_root_offsets,
        header_fusion_bits: dec.header_fusion_bits,
        outline_extensions: dec.outline_extensions,
        decode_inline: dec.decode_inline,
        encode_inline: dec.encode_inline,
        is_recursive: model.is_recursive(tid),
        sroa_delegate_field: dec.sroa_delegate_field,
        emit_bit_window_methods: dec.emit_bit_window_methods.clone(),
    }
}

/// Collects every nominal [`TypeId`] whose internal `decode`/`encode` codec methods are called by
/// emitted unrolled types, unrolled keyed `OpenType`s, custom table arms, or exported alias roots.
fn collect_internal_codec_deps(
    model: &DataModel,
    ir: &RuleIrView<'_>,
    decisions: &CodecDecisions,
    custom_deps: &BTreeSet<TypeId>,
) -> BTreeSet<TypeId> {
    let mut needed = custom_deps.clone();

    for (tid, ltype) in model.active_types() {
        if decisions.is_api_exported(tid)
            && matches!(
                ltype,
                LogicalType::Alias { .. }
                    | LogicalType::SeqOf(_)
                    | LogicalType::FlatSingleIeList(_)
            )
        {
            mark_internal_codec_dep(model, ir, &mut needed, tid);
        }

        match ltype {
            LogicalType::Struct(s) if decisions.tier_of(tid) != ExecTier::TableVm => {
                needed.insert(tid);
                for f in s.all_fields() {
                    mark_internal_codec_dep(model, ir, &mut needed, f.type_id);
                }
            }
            LogicalType::Choice(c) if decisions.tier_of(tid) != ExecTier::TableVm => {
                needed.insert(tid);
                for arm in c.root_arms.iter().chain(c.ext_arms.iter()) {
                    mark_internal_codec_dep(model, ir, &mut needed, arm.type_id);
                }
            }
            LogicalType::KeyedOpenType(ot) if decisions.needs_unrolled_open_type_codec(tid) => {
                for entry in &ot.entries {
                    mark_internal_codec_dep(model, ir, &mut needed, entry.target_tid);
                }
            }
            _ => {}
        }
    }

    needed
}
