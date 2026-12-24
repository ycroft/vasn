//! Phase 3 — Codec Lowering & Table Construction (`LoweredCodec`).
//!
//! Consumes strictly read-only `(&DataModel, &RuleIrView, &CodecDecisions)` — zero
//! `CodegenConfig`, zero `CostModel`, zero `IrTables::members`, and zero target-language strings —
//! to construct:
//! - Minimal on-demand runtime-pruned [`RuntimeIrTables`] (replacing eager `CompactedIr`);
//! - Strongly typed `.rodata` [`TableImage`] descriptors;
//! - Semantically deduplicated [`CustomOpTable`] dispatch entries;
//! - Pre-segmented, dependency-closed [`EmittedImpl`] codec plans for Phase 4.
//!
//! Automatically runs [`verify_lowered`] before returning.

pub mod custom_ops;
pub mod field_map;
pub mod runtime_ir;
pub mod table_image;
pub mod unrolled_plan;
pub mod verify;

use std::collections::BTreeMap;

use vasn_ir::{AlphabetId, TypeId};

use crate::codegen::decide::CodecDecisions;
use crate::codegen::ir_view::RuleIrView;
use crate::codegen::model::DataModel;
use crate::codegen::profile::{CodegenError, CodegenRule};

pub use custom_ops::{
    CanonicalTypeKey, CustomDecodeOp, CustomOpEntry, CustomOpTable, OutlinedDecodeHelper,
    SeqOfLenDecodeSpec,
};
pub use runtime_ir::RuntimeIrTables;
pub use table_image::{
    FieldOptionalMode, FieldStorageOp, FieldTarget, LoweredBatchInt, LoweredBitWindowRun,
    LoweredBitWindowSlot, LoweredChoiceLayout, LoweredExtItem, LoweredFieldEntry,
    LoweredFlatChoiceExt, LoweredFlatContainer, LoweredFlatIeItem, LoweredFlatPduEnv,
    LoweredFlatSingleIe, LoweredIocTable, LoweredSeqOfTable, LoweredStructExt, LoweredStructLayout,
    TableImage,
};
pub use unrolled_plan::{EmittedImpl, EmittedImplKind, FlatTableKind};
pub use verify::verify_lowered;

/// Phase 3 output: complete, verified, target-language-free lowered representation consumed
/// read-only by Phase 4 pure emitters.
#[derive(Clone, Debug)]
pub struct LoweredCodec {
    /// Bound encoding rule (`Aper` or `Uper`).
    pub rule: CodegenRule,
    /// On-demand runtime-pruned `.rodata` IR tables (`SCHEMA_IR`).
    pub runtime_ir: RuntimeIrTables,
    /// Remapping from original `IrTables` `AlphabetId` to runtime `SCHEMA_IR.alphabets` index.
    pub alphabet_remaps: BTreeMap<AlphabetId, AlphabetId>,
    /// Strongly typed `.rodata` Table VM & APER Flat-IE descriptors.
    pub table_image: TableImage,
    /// Semantically deduplicated index-dispatched custom codec table.
    pub custom_ops: CustomOpTable,
    /// Ordered, dependency-closed list of nominal `impl` blocks to emit.
    pub emitted_impls: Vec<EmittedImpl>,
}

impl LoweredCodec {
    /// Returns the remapped runtime [`AlphabetId`] for a known-multiplier string `tid`, if any.
    #[inline]
    pub fn remapped_alphabet(&self, ir: &RuleIrView<'_>, tid: TypeId) -> Option<AlphabetId> {
        let old_aid = ir.custom_alphabet_id(tid)?;
        self.alphabet_remaps.get(&old_aid).copied()
    }
}

/// Executes Phase 3 (`Lower`): builds [`RuntimeIrTables`], [`TableImage`], [`CustomOpTable`],
/// and [`EmittedImpl`] plans, then mechanically validates all index invariants via [`verify_lowered`].
pub fn lower_codec(
    model: &DataModel,
    ir: &RuleIrView<'_>,
    decisions: &CodecDecisions,
) -> Result<LoweredCodec, CodegenError> {
    let mut rt_ir = runtime_ir::RuntimeIrBuilder::new(model, ir);
    let mut custom_ops = custom_ops::CustomOpBuilder::new();
    let table_image = field_map::build_table_image(model, ir, decisions, &mut rt_ir, &mut custom_ops);
    let custom_ops = custom_ops.finish();
    let emitted_impls = unrolled_plan::build_emitted_impls(
        model,
        ir,
        decisions,
        &table_image,
        &custom_ops.custom_codec_deps,
    );
    let (runtime_ir, alphabet_remaps) = rt_ir.finish();

    let lowered = LoweredCodec {
        rule: ir.rule(),
        runtime_ir,
        alphabet_remaps,
        table_image,
        custom_ops,
        emitted_impls,
    };

    verify_lowered(model, decisions, &lowered)?;
    Ok(lowered)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codegen::decide::{CostModel, DecisionConfig, decide_codegen};
    use crate::codegen::model::{ModelConfig, build_data_model};
    use crate::codegen::profile::{ApiExportPolicy, UnrollPolicy};
    use crate::{CompilerConfig, compile_sources};

    fn compile_and_lower(
        asn: &str,
        rule: CodegenRule,
        roots: &[&str],
        unroll: UnrollPolicy,
        hot: &[&str],
    ) -> LoweredCodec {
        let compiled =
            compile_sources(&[("test.asn", asn)], &CompilerConfig::default()).expect("compile ASN.1");
        let tables = compiled.tables.as_view();
        let mcfg = ModelConfig {
            rule,
            roots: roots.iter().map(|s| (*s).to_owned()).collect(),
            flatten_protocol_ie: false,
        };
        let model = build_data_model(&tables, &mcfg).expect("build model");
        let ir = RuleIrView::new(&tables, rule);
        let dcfg = DecisionConfig {
            unroll,
            hot_types: hot.iter().map(|s| (*s).to_owned()).collect(),
            hot_depth: 4,
            api_export: ApiExportPolicy::Roots,
            cost: CostModel::default(),
        };
        let decisions = decide_codegen(&model, &ir, &dcfg).expect("decide");
        lower_codec(&model, &ir, &decisions).expect("lower")
    }

    #[test]
    fn uper_table_lowers_bit_window_batch_int_batch_bool_and_custom_dedup() {
        let asn = r#"
            TestMod DEFINITIONS AUTOMATIC TAGS ::= BEGIN
                Bools ::= SEQUENCE (SIZE(1..8)) OF BOOLEAN
                Ints  ::= SEQUENCE (SIZE(1..8)) OF INTEGER (0..15)
                OidList1 ::= SEQUENCE (SIZE(1..8)) OF OBJECT IDENTIFIER
                OidList2 ::= SEQUENCE (SIZE(1..8)) OF OBJECT IDENTIFIER
                Root ::= SEQUENCE {
                    a INTEGER (0..7),
                    b INTEGER (0..7),
                    c BOOLEAN,
                    bools Bools,
                    ints  Ints,
                    o1    OidList1,
                    o2    OidList2
                }
            END
        "#;
        let lowered = compile_and_lower(asn, CodegenRule::Uper, &["Root"], UnrollPolicy::None, &[]);

        // BitWindowRun should cover (a, b, c) as 1 run with 3 slots.
        assert_eq!(lowered.table_image.bit_window_runs.len(), 1);
        assert_eq!(lowered.table_image.bit_window_slots.len(), 3);
        // BatchBool + BatchInt both lower into UPER_BATCH_INTS.
        assert_eq!(lowered.table_image.batch_ints.len(), 2);
        // OidList1 and OidList2 share identical semantic type + decode/encode keys -> deduped!
        let full_customs: Vec<_> = lowered
            .custom_ops
            .entries
            .iter()
            .filter(|e| e.encode_target.is_some())
            .collect();
        assert_eq!(full_customs.len(), 1);
        assert!(lowered.custom_ops.uses_custom_slice_helper);
    }

    #[test]
    fn aper_table_and_unrolled_lower_and_pass_verify() {
        let asn = r#"
            TestMod DEFINITIONS AUTOMATIC TAGS ::= BEGIN
                Sub ::= SEQUENCE {
                    x INTEGER (0..15),
                    y BOOLEAN
                }
                Ch ::= CHOICE {
                    s Sub,
                    n NULL
                }
                Root ::= SEQUENCE {
                    sub Sub,
                    ch  Ch,
                    raw OCTET STRING (SIZE(1..32)),
                    ...,
                    [[
                        e1 INTEGER (0..255) OPTIONAL,
                        e2 BOOLEAN
                    ]]
                }
            END
        "#;
        let lowered_table =
            compile_and_lower(asn, CodegenRule::Aper, &["Root"], UnrollPolicy::None, &[]);
        assert_eq!(lowered_table.table_image.structs.len(), 2);
        assert_eq!(lowered_table.table_image.choices.len(), 1);
        assert_eq!(lowered_table.table_image.struct_exts.len(), 1);
        assert_eq!(lowered_table.table_image.ext_items.len(), 1);
        assert!(lowered_table.table_image.ext_items[0].is_group);

        let lowered_unrolled =
            compile_and_lower(asn, CodegenRule::Aper, &["Root"], UnrollPolicy::All, &[]);
        assert!(lowered_unrolled.table_image.is_empty());
        assert_eq!(lowered_unrolled.emitted_impls.len(), 3);
    }

    #[test]
    fn verify_lowered_catches_out_of_bounds_index() {
        let asn = r#"
            TestMod DEFINITIONS AUTOMATIC TAGS ::= BEGIN
                Root ::= SEQUENCE { x INTEGER (0..7), y BOOLEAN }
            END
        "#;
        let compiled =
            compile_sources(&[("test.asn", asn)], &CompilerConfig::default()).expect("compile ASN.1");
        let tables = compiled.tables.as_view();
        let mcfg = ModelConfig {
            rule: CodegenRule::Uper,
            roots: vec!["Root".into()],
            flatten_protocol_ie: false,
        };
        let model = build_data_model(&tables, &mcfg).expect("build model");
        let ir = RuleIrView::new(&tables, CodegenRule::Uper);
        let dcfg = DecisionConfig {
            unroll: UnrollPolicy::None,
            hot_types: Vec::new(),
            hot_depth: 4,
            api_export: ApiExportPolicy::Roots,
            cost: CostModel::default(),
        };
        let decisions = decide_codegen(&model, &ir, &dcfg).expect("decide");
        let mut lowered = lower_codec(&model, &ir, &decisions).expect("lower");

        // Corrupt a BitWindowRun index and verify verify_lowered rejects it.
        lowered.table_image.fields[0].op = FieldStorageOp::BitWindowRun { run_idx: 999 };
        assert!(verify_lowered(&model, &decisions, &lowered).is_err());
    }

    #[test]
    fn m9_flat_ie_auto_unroll_respects_threshold_ext_container_api_roots_and_prunes_rodata() {
        let big_entries = (1..=14)
            .map(|i| {
                format!("            {{ ID {i} CRITICALITY ignore TYPE SmallInt PRESENCE optional }}")
            })
            .collect::<Vec<_>>()
            .join(" |\n");
        let asn = format!(
            r#"
        M9FlatLowerMod DEFINITIONS AUTOMATIC TAGS ::= BEGIN
        ProtocolIE-ID ::= INTEGER (0..65535)
        ProcedureCode ::= INTEGER (0..255)
        Criticality ::= ENUMERATED {{ reject, ignore, notify }}
        Presence ::= ENUMERATED {{ optional, conditional, mandatory }}

        MINI-IES ::= CLASS {{
            &id          ProtocolIE-ID UNIQUE,
            &criticality Criticality,
            &Value,
            &presence    Presence
        }} WITH SYNTAX {{
            ID          &id
            CRITICALITY &criticality
            TYPE        &Value
            PRESENCE    &presence
        }}

        MINI-EXT-IES ::= CLASS {{
            &id          ProtocolIE-ID UNIQUE,
            &criticality Criticality,
            &Extension,
            &presence    Presence
        }} WITH SYNTAX {{
            ID          &id
            CRITICALITY &criticality
            EXTENSION   &Extension
            PRESENCE    &presence
        }}

        MINI-PROC ::= CLASS {{
            &InitiatingMessage,
            &procedureCode ProcedureCode UNIQUE,
            &criticality   Criticality DEFAULT ignore
        }} WITH SYNTAX {{
            INITIATING MESSAGE &InitiatingMessage
            PROCEDURE CODE     &procedureCode
            [CRITICALITY       &criticality]
        }}

        ProtocolIE-Container {{ MINI-IES : SetParam }} ::=
            SEQUENCE (SIZE (0..65535)) OF ProtocolIE-Field {{{{ SetParam }}}}

        ProtocolIE-Field {{ MINI-IES : SetParam }} ::= SEQUENCE {{
            id          MINI-IES.&id          ({{SetParam}}),
            criticality MINI-IES.&criticality ({{SetParam}}{{@id}}),
            value       MINI-IES.&Value       ({{SetParam}}{{@id}})
        }}

        ProtocolExtensionContainer {{ MINI-EXT-IES : ExtSetParam }} ::=
            SEQUENCE (SIZE (1..65535)) OF ProtocolExtensionField {{{{ ExtSetParam }}}}

        ProtocolExtensionField {{ MINI-EXT-IES : ExtSetParam }} ::= SEQUENCE {{
            id             MINI-EXT-IES.&id          ({{ExtSetParam}}),
            criticality    MINI-EXT-IES.&criticality ({{ExtSetParam}}{{@id}}),
            extensionValue MINI-EXT-IES.&Extension   ({{ExtSetParam}}{{@id}})
        }}

        SmallInt ::= INTEGER (0..255)
        InnerPayload ::= SEQUENCE {{
            x SmallInt,
            exts ProtocolExtensionContainer {{{{ InnerExts }}}} OPTIONAL
        }}
        InnerExts MINI-EXT-IES ::= {{
            {{ ID 100 CRITICALITY ignore EXTENSION SmallInt PRESENCE optional }},
            ...
        }}

        SmallMsg ::= SEQUENCE {{
            protocolIEs ProtocolIE-Container {{{{ SmallMsgIEs }}}},
            ...
        }}
        SmallMsgIEs MINI-IES ::= {{
            {{ ID 1 CRITICALITY reject TYPE SmallInt PRESENCE mandatory }} |
            {{ ID 2 CRITICALITY ignore TYPE InnerPayload PRESENCE optional }},
            ...
        }}

        BigMsg ::= SEQUENCE {{
            protocolIEs ProtocolIE-Container {{{{ BigMsgIEs }}}},
            ...
        }}
        BigMsgIEs MINI-IES ::= {{
{big_entries},
            ...
        }}

        MiniProcs MINI-PROC ::= {{
            {{ INITIATING MESSAGE SmallMsg PROCEDURE CODE 1 CRITICALITY reject }} |
            {{ INITIATING MESSAGE BigMsg   PROCEDURE CODE 2 CRITICALITY ignore }},
            ...
        }}

        InitiatingMessage ::= SEQUENCE {{
            procedureCode MINI-PROC.&procedureCode ({{MiniProcs}}),
            criticality   MINI-PROC.&criticality   ({{MiniProcs}}{{@procedureCode}}),
            value         MINI-PROC.&InitiatingMessage ({{MiniProcs}}{{@procedureCode}})
        }}

        Mini-PDU ::= CHOICE {{
            initiatingMessage InitiatingMessage,
            ...
        }}
        END
        "#
        );

        let compiled = compile_sources(&[("m9_lower.asn", &asn)], &CompilerConfig::default())
            .expect("compile m9_lower");
        let tables = compiled.tables.as_view();
        let mcfg = ModelConfig {
            rule: CodegenRule::Aper,
            roots: vec!["Mini-PDU".into()],
            flatten_protocol_ie: true,
        };
        let model = build_data_model(&tables, &mcfg).expect("build flat model");
        let ir = RuleIrView::new(&tables, CodegenRule::Aper);

        let find_tid = |name: &str| {
            model
                .active_types()
                .find_map(|(tid, _)| (ir.type_name(tid) == Some(name)).then_some(tid))
                .unwrap_or_else(|| panic!("missing active type {name}"))
        };
        let env_tid = find_tid("InitiatingMessage");
        let small_tid = find_tid("SmallMsg");
        let big_tid = find_tid("BigMsg");
        let inner_tid = find_tid("InnerPayload");
        let ext_cont_tid = model
            .active_types()
            .find_map(|(tid, lt)| {
                matches!(lt, crate::codegen::model::LogicalType::FlatIeContainer(c) if c.is_ext_container)
                    .then_some(tid)
            })
            .expect("expected active IS_EXT_CONTAINER FlatIeContainer");

        // 1. Auto-Unroll (`max_auto_flat_ie_entries = 12`, `--api=roots`):
        //    - InitiatingMessage (FlatPduEnvelope) & SmallMsg (2 <= 12) unroll + InlineHint::Never
        //      and are pruned from TableImage;
        //    - BigMsg (14 > 12) and IS_EXT_CONTAINER remain in TableVm;
        //    - InnerPayload (referenced by unrolled SmallMsg) stays in `emitted_impls`.
        let dcfg_auto = DecisionConfig {
            unroll: UnrollPolicy::Auto,
            hot_types: Vec::new(),
            hot_depth: 4,
            api_export: ApiExportPolicy::Roots,
            cost: CostModel::default(),
        };
        let decs_auto = decide_codegen(&model, &ir, &dcfg_auto).expect("decide auto");
        let lowered_auto = lower_codec(&model, &ir, &decs_auto).expect("lower auto");

        assert_eq!(decs_auto.tier_of(env_tid), crate::codegen::decide::ExecTier::Unrolled);
        assert_eq!(decs_auto.tier_of(small_tid), crate::codegen::decide::ExecTier::Unrolled);
        assert_eq!(
            decs_auto.decision(env_tid).unwrap().decode_inline,
            crate::codegen::decide::InlineHint::Never
        );
        assert_eq!(
            decs_auto.decision(small_tid).unwrap().encode_inline,
            crate::codegen::decide::InlineHint::Never
        );
        assert_eq!(decs_auto.tier_of(big_tid), crate::codegen::decide::ExecTier::TableVm);
        assert_eq!(
            decs_auto.tier_of(ext_cont_tid),
            crate::codegen::decide::ExecTier::TableVm
        );

        assert!(!lowered_auto.table_image.flat_pdu_env_indices.contains_key(&env_tid));
        assert!(!lowered_auto.table_image.flat_container_indices.contains_key(&small_tid));
        assert!(lowered_auto.table_image.flat_container_indices.contains_key(&big_tid));
        assert!(lowered_auto.table_image.flat_container_indices.contains_key(&ext_cont_tid));

        assert!(lowered_auto.emitted_impls.iter().any(|e| {
            e.tid == env_tid && e.kind == EmittedImplKind::FlatPduEnvelopeCodegen
        }));
        assert!(lowered_auto.emitted_impls.iter().any(|e| {
            e.tid == small_tid && e.kind == EmittedImplKind::FlatIeContainerCodegen
        }));
        assert!(lowered_auto.emitted_impls.iter().any(|e| e.tid == inner_tid));

        // 2. `max_auto_flat_ie_entries = 0` disables BOTH FlatPduEnvelope & FlatIeContainer unrolling.
        let dcfg_zero = DecisionConfig {
            cost: CostModel {
                max_auto_flat_ie_entries: 0,
                ..CostModel::default()
            },
            ..dcfg_auto.clone()
        };
        let decs_zero = decide_codegen(&model, &ir, &dcfg_zero).expect("decide zero");
        let lowered_zero = lower_codec(&model, &ir, &decs_zero).expect("lower zero");
        assert_eq!(decs_zero.tier_of(env_tid), crate::codegen::decide::ExecTier::TableVm);
        assert_eq!(decs_zero.tier_of(small_tid), crate::codegen::decide::ExecTier::TableVm);
        assert!(lowered_zero.table_image.flat_pdu_env_indices.contains_key(&env_tid));
        assert!(lowered_zero.table_image.flat_container_indices.contains_key(&small_tid));

        // 3. Pure Table (`unroll = None`) keeps everything in TableVm.
        let dcfg_tbl = DecisionConfig {
            unroll: UnrollPolicy::None,
            ..dcfg_auto
        };
        let decs_tbl = decide_codegen(&model, &ir, &dcfg_tbl).expect("decide table");
        assert_eq!(decs_tbl.tier_of(env_tid), crate::codegen::decide::ExecTier::TableVm);
        assert_eq!(decs_tbl.tier_of(small_tid), crate::codegen::decide::ExecTier::TableVm);
    }
}

