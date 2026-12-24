//! Dependency-closed `EmittedImpl` schedule for Phase 4 (`lower/unrolled_plan.rs`).
//!
//! Computes only what genuinely belongs to Phase 3:
//! - Internal codec dependency closure (`collect_internal_codec_deps`) so Phase 4 iterates
//!   `lowered.emitted_impls` in order with zero scheduling or visibility logic;
//! - Lightweight [`EmittedImplKind`] table-index tags pointing into [`TableImage`] for Table VM
//!   and APER Flat-IE wrappers. All optimization plans (`SeqRootSegment`, header fusion, SROA,
//!   inline hints, etc.) remain exclusively in Phase 2 [`CodecDecisions`] without mirroring.

use std::collections::BTreeSet;

use vasn_ir::TypeId;

use crate::codegen::decide::{CodecDecisions, ExecTier};
use crate::codegen::ir_view::RuleIrView;
use crate::codegen::lower::custom_ops::mark_internal_codec_dep;
use crate::codegen::lower::table_image::TableImage;
use crate::codegen::model::{DataModel, LogicalType};

/// Target APER Flat-IE engine pool for an [`EmittedImplKind::FlatTable`] wrapper.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum FlatTableKind {
    /// `APER_TABLE_SCHEMA.flat_ie.containers[idx]`
    Container(u32),
    /// `APER_TABLE_SCHEMA.flat_ie.choices[idx]`
    ChoiceExt(u32),
    /// `APER_TABLE_SCHEMA.flat_ie.pdu_envelopes[idx]`
    PduEnvelope(u32),
}

/// Lightweight Phase 3 dispatch/index tag for each nominal `impl` block rendered by Phase 4.
///
/// Carries zero duplicated Phase 2 decision fields — Phase 4 reads optimization plans directly
/// from [`CodecDecisions::decision`].
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum EmittedImplKind {
    /// `ENUMERATED` codec.
    Enum,
    /// Table VM `SEQUENCE`/`SET` wrapper pointing to `TableImage::structs[struct_idx]`.
    StructTableVm {
        /// Index into `TableImage::structs`.
        struct_idx: u32,
    },
    /// Specialized per-type generated `SEQUENCE`/`SET` codec (`ColdGen` or `Unrolled`).
    StructCodegen,
    /// Table VM `CHOICE` wrapper pointing to `TableImage::choices[choice_idx]`.
    ChoiceTableVm {
        /// Index into `TableImage::choices`.
        choice_idx: u32,
    },
    /// Specialized per-type generated `CHOICE` codec (`ColdGen` or `Unrolled`).
    ChoiceCodegen,
    /// Unrolled keyed `OpenType` codec (`__decode_with_key_into` / `encode_with_key`).
    KeyedOpenType,
    /// APER flattened ProtocolIE Table wrapper (`Container`, `ChoiceExt`, or `PduEnvelope`).
    FlatTable(FlatTableKind),
    /// Specialized APER unrolled `FlatIeContainer` codec (M9).
    FlatIeContainerCodegen,
    /// Specialized APER unrolled `FlatPduEnvelope` codec (M9).
    FlatPduEnvelopeCodegen,
}

/// One nominal `impl` block to emit in Phase 4, already filtered by API export & dep closure.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct EmittedImpl {
    /// Nominal `TypeId`.
    pub tid: TypeId,
    /// `true` if `pub fn decode/encode/decode_pdu/encode_pdu` APIs are exported.
    pub export_pub: bool,
    /// Dispatch kind and Table VM descriptor index (if any).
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
        if decisions.decision(tid).is_none() {
            continue;
        }
        let export_pub = decisions.is_api_exported(tid);
        let emit_codec = export_pub || needed_internal.contains(&tid);

        let kind = match ltype {
            LogicalType::FlatIeContainer(_) if emit_codec => {
                if let Some(&idx) = image.flat_container_indices.get(&tid) {
                    Some(EmittedImplKind::FlatTable(FlatTableKind::Container(idx)))
                } else {
                    Some(EmittedImplKind::FlatIeContainerCodegen)
                }
            }
            LogicalType::FlatChoiceExt(_) if emit_codec => image
                .flat_choice_ext_indices
                .get(&tid)
                .map(|&idx| EmittedImplKind::FlatTable(FlatTableKind::ChoiceExt(idx))),
            LogicalType::FlatPduEnvelope(_) if emit_codec => {
                if let Some(&idx) = image.flat_pdu_env_indices.get(&tid) {
                    Some(EmittedImplKind::FlatTable(FlatTableKind::PduEnvelope(idx)))
                } else {
                    Some(EmittedImplKind::FlatPduEnvelopeCodegen)
                }
            }
            LogicalType::Enum(_) if emit_codec => Some(EmittedImplKind::Enum),
            LogicalType::Struct(_) if emit_codec => {
                if let Some(&struct_idx) = image.struct_indices.get(&tid) {
                    Some(EmittedImplKind::StructTableVm { struct_idx })
                } else {
                    Some(EmittedImplKind::StructCodegen)
                }
            }
            LogicalType::Choice(_) if emit_codec => {
                if let Some(&choice_idx) = image.choice_indices.get(&tid) {
                    Some(EmittedImplKind::ChoiceTableVm { choice_idx })
                } else {
                    Some(EmittedImplKind::ChoiceCodegen)
                }
            }
            LogicalType::KeyedOpenType(_) if decisions.needs_unrolled_open_type_codec(tid) => {
                Some(EmittedImplKind::KeyedOpenType)
            }
            _ => None,
        };

        if let Some(kind) = kind {
            impls.push(EmittedImpl {
                tid,
                export_pub,
                kind,
            });
        }
    }

    impls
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
            LogicalType::FlatIeContainer(c) if decisions.tier_of(tid) != ExecTier::TableVm => {
                needed.insert(tid);
                for entry in &c.entries {
                    mark_internal_codec_dep(model, ir, &mut needed, entry.target_tid);
                }
            }
            LogicalType::FlatPduEnvelope(env) if decisions.tier_of(tid) != ExecTier::TableVm => {
                needed.insert(tid);
                for entry in &env.entries {
                    mark_internal_codec_dep(model, ir, &mut needed, entry.target_tid);
                }
            }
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
