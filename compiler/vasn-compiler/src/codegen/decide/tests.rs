//! Unit tests for Phase 2 (`decide/`): policies, cost gates, fixpoint convergence, SROA,
//! canonical `SeqRootSegment` rewriting, and invariant verification.

use super::*;
use crate::codegen::model::{ModelConfig, build_data_model};
use crate::codegen::profile::{ApiExportPolicy, CodegenConfig, CodegenProfile};
use crate::{CompiledSchema, CompilerConfig, compile_sources};

fn compile_and_decide(
    asn: &str,
    rule: CodegenRule,
    roots: &[&str],
    flatten: bool,
    unroll: UnrollPolicy,
    hot: &[&str],
) -> (CompiledSchema, DataModel, CodecDecisions) {
    let compiled =
        compile_sources(&[("test.asn", asn)], &CompilerConfig::default()).expect("compile ASN.1");
    let tables = compiled.tables.as_view();
    let mcfg = ModelConfig {
        rule,
        roots: roots.iter().map(|s| (*s).to_owned()).collect(),
        flatten_protocol_ie: flatten,
        arena_ref_opt_bytes: crate::codegen::DEFAULT_ARENA_REF_OPT_BYTES,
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
    let decisions = decide_codegen(&model, &ir, &dcfg).expect("decide codegen");
    (compiled, model, decisions)
}

fn find_tid(ir: &RuleIrView<'_>, model: &DataModel, name: &str) -> TypeId {
    model
        .active_types()
        .find_map(|(tid, _)| (ir.type_name(tid) == Some(name)).then_some(tid))
        .unwrap_or_else(|| panic!("type `{name}` not found in active model"))
}

#[test]
fn pure_table_keeps_table_driven_opts_without_promoting_unrolled() {
    let asn = r#"
        TestMod DEFINITIONS AUTOMATIC TAGS ::= BEGIN
            BoolList ::= SEQUENCE (SIZE(1..16)) OF BOOLEAN
            IntList  ::= SEQUENCE (SIZE(1..16)) OF INTEGER (0..15)
            Pair     ::= SEQUENCE { a INTEGER (0..7), b INTEGER (0..7) }
            PairList ::= SEQUENCE (SIZE(1..16)) OF Pair
            Root     ::= SEQUENCE {
                flags BoolList,
                ints  IntList,
                pairs PairList,
                x     INTEGER (0..7),
                y     INTEGER (0..7),
                z     BOOLEAN
            }
        END
    "#;
    let (compiled, model, decs) = compile_and_decide(
        asn,
        CodegenRule::Uper,
        &["Root"],
        false,
        UnrollPolicy::None,
        &[],
    );
    let tables = compiled.tables.as_view();
    let ir = RuleIrView::new(&tables, CodegenRule::Uper);

    let root_tid = find_tid(&ir, &model, "Root");
    let root_dec = decs.decision(root_tid).unwrap();
    assert_eq!(root_dec.tier, ExecTier::TableVm);
    assert_eq!(root_dec.reasons, UnrollReason::NONE);
    assert_eq!(root_dec.fused_bit_windows().count(), 0);
    assert!(!root_dec.table_bit_windows().is_empty());

    let bl_tid = find_tid(&ir, &model, "BoolList");
    assert!(matches!(
        decs.seq_of_decision(&ir, bl_tid),
        SeqOfDecision::BatchBool(_)
    ));
    let il_tid = find_tid(&ir, &model, "IntList");
    assert!(matches!(
        decs.seq_of_decision(&ir, il_tid),
        SeqOfDecision::BatchInt(_)
    ));
    // BatchStruct is CodegenOnly and must stay Standard in Pure Table.
    let pl_tid = find_tid(&ir, &model, "PairList");
    assert_eq!(*decs.seq_of_decision(&ir, pl_tid), SeqOfDecision::Standard);
}

#[test]
fn seq_of_priority_batch_bool_beats_batch_struct_for_bool_wrapper() {
    let asn = r#"
        TestMod DEFINITIONS AUTOMATIC TAGS ::= BEGIN
            BoolWrap ::= SEQUENCE { flag BOOLEAN }
            WrapList ::= SEQUENCE (SIZE(1..16)) OF BoolWrap
            Root     ::= SEQUENCE { list WrapList }
        END
    "#;
    let (compiled, model, decs) = compile_and_decide(
        asn,
        CodegenRule::Uper,
        &["Root"],
        false,
        UnrollPolicy::Auto,
        &[],
    );
    let tables = compiled.tables.as_view();
    let ir = RuleIrView::new(&tables, CodegenRule::Uper);
    let wl_tid = find_tid(&ir, &model, "WrapList");
    assert!(matches!(
        decs.seq_of_decision(&ir, wl_tid),
        SeqOfDecision::BatchBool(bb) if !bb.direct_bool
    ));
    // Must NOT promote WrapList or BoolWrap to Unrolled!
    assert_eq!(decs.tier_of(wl_tid), ExecTier::TableVm);
    let bw_tid = find_tid(&ir, &model, "BoolWrap");
    assert!(
        decs.decision(bw_tid)
            .unwrap()
            .emit_bit_window_methods()
            .is_none()
    );
}

#[test]
fn fixed_bit_window_and_sparse_preamble_compose_disjointly_in_auto() {
    let asn = r#"
        TestMod DEFINITIONS AUTOMATIC TAGS ::= BEGIN
            Root ::= SEQUENCE {
                a INTEGER (0..7),
                b INTEGER (0..7),
                c BOOLEAN,
                o1 INTEGER (0..255) OPTIONAL,
                o2 INTEGER (0..255) OPTIONAL,
                o3 INTEGER (0..255) OPTIONAL,
                o4 INTEGER (0..255) OPTIONAL,
                o5 INTEGER (0..255) OPTIONAL,
                o6 INTEGER (0..255) OPTIONAL,
                o7 INTEGER (0..255) OPTIONAL,
                o8 INTEGER (0..255) OPTIONAL
            }
        END
    "#;
    let (compiled, model, decs) = compile_and_decide(
        asn,
        CodegenRule::Uper,
        &["Root"],
        false,
        UnrollPolicy::Auto,
        &[],
    );
    let tables = compiled.tables.as_view();
    let ir = RuleIrView::new(&tables, CodegenRule::Uper);
    let root_tid = find_tid(&ir, &model, "Root");
    let root_dec = decs.decision(root_tid).unwrap();
    assert_eq!(root_dec.tier, ExecTier::Unrolled);
    assert!(root_dec.reasons.is_auto());
    assert_eq!(root_dec.fused_bit_windows().count(), 1);
    assert_eq!(root_dec.sparse_preambles().count(), 1);
    assert_eq!(root_dec.seq_segments().len(), 2);
    assert!(root_dec.table_bit_windows().is_empty());
    assert_eq!(root_dec.decode_inline, InlineHint::Normal);
}

#[test]
fn hot_promotion_enables_sroa_and_inline_always() {
    let asn = r#"
        TestMod DEFINITIONS AUTOMATIC TAGS ::= BEGIN
            FastMsg ::= SEQUENCE { a INTEGER (0..15), b BOOLEAN }
            HeavyMsg ::= SEQUENCE { payload OCTET STRING }
            MsgChoice ::= CHOICE { fast FastMsg, heavy HeavyMsg }
            Wrapper ::= SEQUENCE { msg MsgChoice }
        END
    "#;
    let (compiled, model, decs) = compile_and_decide(
        asn,
        CodegenRule::Uper,
        &["Wrapper"],
        false,
        UnrollPolicy::None,
        &["Wrapper"],
    );
    let tables = compiled.tables.as_view();
    let ir = RuleIrView::new(&tables, CodegenRule::Uper);

    let wrap_tid = find_tid(&ir, &model, "Wrapper");
    let ch_tid = find_tid(&ir, &model, "MsgChoice");
    let fast_tid = find_tid(&ir, &model, "FastMsg");

    let ch_dec = decs.decision(ch_tid).unwrap();
    assert_eq!(ch_dec.tier, ExecTier::Unrolled);
    assert!(matches!(
        ch_dec.choice_plan(),
        Some(ChoicePlan::Codegen { sroa_split_arms, .. }) if *sroa_split_arms == Some(vec![0])
    ));
    assert_eq!(ch_dec.decode_inline, InlineHint::Always);
    assert_eq!(ch_dec.encode_inline, InlineHint::Normal);

    let wrap_dec = decs.decision(wrap_tid).unwrap();
    assert!(matches!(
        wrap_dec.struct_plan().map(|sp| &sp.body),
        Some(StructBodyPlan::Codegen { sroa_delegate_field, .. }) if *sroa_delegate_field == Some(0)
    ));

    let fast_dec = decs.decision(fast_tid).unwrap();
    assert_eq!(fast_dec.decode_inline, InlineHint::Always);
    assert_eq!(fast_dec.encode_inline, InlineHint::Always);
}

#[test]
fn verify_decisions_catches_inconsistent_state() {
    let asn = r#"
        TestMod DEFINITIONS AUTOMATIC TAGS ::= BEGIN
            Root ::= SEQUENCE { a INTEGER (0..7), b INTEGER (0..7) }
        END
    "#;
    let (compiled, model, mut decs) = compile_and_decide(
        asn,
        CodegenRule::Uper,
        &["Root"],
        false,
        UnrollPolicy::Auto,
        &[],
    );
    let tables = compiled.tables.as_view();
    let ir = RuleIrView::new(&tables, CodegenRule::Uper);
    let root_tid = find_tid(&ir, &model, "Root");

    // 1. Break invariant: Unrolled type with empty reasons.
    decs.types.get_mut(&root_tid).unwrap().reasons = UnrollReason::NONE;
    assert!(verify_decisions(&model, &decs).is_err());

    // 2. Break invariant: TableVm with StructBodyPlan::Codegen still attached.
    decs.types.get_mut(&root_tid).unwrap().tier = ExecTier::TableVm;
    assert!(verify_decisions(&model, &decs).is_err());

    // 3. Break invariant: truncated SeqRootSegment stream (gap in `0..root_cnt`).
    let root_dec = decs.types.get_mut(&root_tid).unwrap();
    root_dec.tier = ExecTier::Unrolled;
    root_dec.reasons = UnrollReason::AUTO;
    if let TypePlanKind::Struct(sp) = &mut root_dec.plan {
        if let StructBodyPlan::Codegen { segments, .. } = &mut sp.body {
            segments.clear();
        }
    }
    assert!(verify_decisions(&model, &decs).is_err());
}

#[test]
fn batch_struct_activates_element_window_methods_in_auto() {
    let asn = r#"
        TestMod DEFINITIONS AUTOMATIC TAGS ::= BEGIN
            CellEntry ::= SEQUENCE {
                pci   INTEGER (0..503),
                rsrp  INTEGER (0..97),
                valid BOOLEAN
            }
            CellList ::= SEQUENCE (SIZE(1..16)) OF CellEntry
            Root     ::= SEQUENCE { cells CellList }
        END
    "#;
    let (compiled, model, decs) = compile_and_decide(
        asn,
        CodegenRule::Uper,
        &["Root"],
        false,
        UnrollPolicy::Auto,
        &[],
    );
    let tables = compiled.tables.as_view();
    let ir = RuleIrView::new(&tables, CodegenRule::Uper);
    let list_tid = find_tid(&ir, &model, "CellList");
    let elem_tid = find_tid(&ir, &model, "CellEntry");

    assert!(matches!(
        decs.seq_of_decision(&ir, list_tid),
        SeqOfDecision::BatchStruct(bs) if bs.elem_tid == elem_tid && bs.stride_bits == 17
    ));
    let elem_dec = decs.decision(elem_tid).unwrap();
    assert!(elem_dec.emit_bit_window_methods().is_some());
    assert_eq!(elem_dec.tier, ExecTier::Unrolled);
}

#[test]
fn decision_config_projects_from_codegen_config() {
    let cfg = CodegenConfig {
        rule: CodegenRule::Uper,
        roots: vec!["Root".into()],
        profile: CodegenProfile {
            unroll: UnrollPolicy::Auto,
            hot_types: vec!["HotType".into()],
            hot_depth: 3,
            api_export: ApiExportPolicy::All,
            ..CodegenProfile::default()
        },
        ..CodegenConfig::default()
    };
    let dcfg = DecisionConfig::from_codegen_config(&cfg);
    assert_eq!(dcfg.unroll, UnrollPolicy::Auto);
    assert_eq!(dcfg.hot_types, vec!["HotType".to_owned()]);
    assert_eq!(dcfg.hot_depth, 3);
    assert_eq!(dcfg.api_export, ApiExportPolicy::All);
    assert_eq!(dcfg.cost, CostModel::default());
}

#[test]
fn unknown_and_unreachable_hot_types_error_across_all_policies() {
    let asn = r#"
        TestMod DEFINITIONS AUTOMATIC TAGS ::= BEGIN
            UsedLeaf ::= SEQUENCE { a INTEGER (0..15), b BOOLEAN }
            UnusedPdu ::= SEQUENCE { x INTEGER (0..255) }
            Root ::= SEQUENCE { leaf UsedLeaf }
        END
    "#;
    let compiled = compile_sources(&[("hot_err.asn", asn)], &CompilerConfig::default())
        .expect("compile TestMod");
    let tables = compiled.tables.as_view();
    let model = build_data_model(
        &tables,
        &ModelConfig {
            rule: CodegenRule::Uper,
            roots: vec!["Root".to_owned()],
            flatten_protocol_ie: false,
            arena_ref_opt_bytes: crate::codegen::DEFAULT_ARENA_REF_OPT_BYTES,
        },
    )
    .expect("build model");
    let ir = RuleIrView::new(&tables, CodegenRule::Uper);

    // Nonexistent typo must fail under Auto, None, and All!
    for policy in [UnrollPolicy::Auto, UnrollPolicy::None, UnrollPolicy::All] {
        let dcfg = DecisionConfig {
            unroll: policy,
            hot_types: vec!["NonExistentTypo".to_owned()],
            hot_depth: 4,
            api_export: ApiExportPolicy::Roots,
            cost: CostModel::default(),
        };
        let err = decide_codegen(&model, &ir, &dcfg)
            .expect_err("nonexistent hot type must fail");
        assert_eq!(
            err,
            CodegenError::UnknownHotType("NonExistentTypo".to_owned()),
            "policy={policy:?}"
        );
    }

    // Exists in schema (`UnusedPdu`) but unreachable from `Root` must fail too!
    let unreachable_cfg = DecisionConfig {
        unroll: UnrollPolicy::Auto,
        hot_types: vec!["UnusedPdu".to_owned()],
        hot_depth: 4,
        api_export: ApiExportPolicy::Roots,
        cost: CostModel::default(),
    };
    assert_eq!(
        decide_codegen(&model, &ir, &unreachable_cfg).unwrap_err(),
        CodegenError::UnknownHotType("UnusedPdu".to_owned())
    );

    // Missing DebugMeta with non-empty hot_types must return InvalidConfig!
    let mut stripped_tables = tables;
    stripped_tables.debug = None;
    let stripped_ir = RuleIrView::new(&stripped_tables, CodegenRule::Uper);
    let err = decide_codegen(
        &model,
        &stripped_ir,
        &DecisionConfig {
            unroll: UnrollPolicy::Auto,
            hot_types: vec!["Root".to_owned()],
            hot_depth: 4,
            api_export: ApiExportPolicy::Roots,
            cost: CostModel::default(),
        },
    )
    .expect_err("hot_types without DebugMeta must fail");
    assert!(
        matches!(err, CodegenError::InvalidConfig(ref m) if m.contains("DebugMeta")),
        "unexpected error: {err:?}"
    );
}

#[test]
fn flat_suppressed_hot_type_is_gracefully_skipped() {
    let asn = r#"
        FlatHotMod DEFINITIONS AUTOMATIC TAGS ::= BEGIN
            ProtocolIE-ID ::= INTEGER (0..65535)
            Criticality ::= ENUMERATED { reject, ignore, notify }
            Presence ::= ENUMERATED { optional, conditional, mandatory }

            MINI-IES ::= CLASS {
                &id             ProtocolIE-ID UNIQUE,
                &criticality    Criticality,
                &Value,
                &presence       Presence
            } WITH SYNTAX {
                ID              &id
                CRITICALITY     &criticality
                TYPE            &Value
                PRESENCE        &presence
            }

            ProtocolIE-Container { MINI-IES : SetParam } ::=
                SEQUENCE (SIZE (0..65535)) OF ProtocolIE-Field {{ SetParam }}

            ProtocolIE-Field { MINI-IES : SetParam } ::= SEQUENCE {
                id          MINI-IES.&id           ({SetParam}),
                criticality MINI-IES.&criticality  ({SetParam}{@id}),
                value       MINI-IES.&Value        ({SetParam}{@id})
            }

            ItemVal ::= SEQUENCE { a INTEGER (0..15), b BOOLEAN }
            MyMsg ::= SEQUENCE {
                protocolIEs ProtocolIE-Container {{ MyMsgIEs }},
                ...
            }
            MyMsgIEs MINI-IES ::= {
                { ID 1 CRITICALITY reject TYPE ItemVal PRESENCE mandatory },
                ...
            }
        END
    "#;
    let compiled = compile_sources(&[("flat_hot.asn", asn)], &CompilerConfig::default())
        .expect("compile FlatHotMod");
    let tables = compiled.tables.as_view();
    let model = build_data_model(
        &tables,
        &ModelConfig {
            rule: CodegenRule::Aper,
            roots: vec!["MyMsg".to_owned()],
            flatten_protocol_ie: true,
            arena_ref_opt_bytes: crate::codegen::DEFAULT_ARENA_REF_OPT_BYTES,
        },
    )
    .expect("build flat model");
    let ir = RuleIrView::new(&tables, CodegenRule::Aper);

    // Find a flat-suppressed reachable type name (e.g. the inner ProtocolIE-Container/Field).
    let suppressed_name = model
        .reachable
        .iter()
        .copied()
        .filter(|&tid| model.is_flat_suppressed(tid))
        .find_map(|tid| ir.type_name(tid).map(str::to_owned))
        .expect("expected at least one flat-suppressed reachable type");

    let dcfg = DecisionConfig {
        unroll: UnrollPolicy::Auto,
        hot_types: vec![suppressed_name, "ItemVal".to_owned()],
        hot_depth: 4,
        api_export: ApiExportPolicy::Roots,
        cost: CostModel::default(),
    };
    let decs = decide_codegen(&model, &ir, &dcfg)
        .expect("flat-suppressed hot type must be skipped without error");
    let item_tid = find_tid(&ir, &model, "ItemVal");
    assert!(decs.decision(item_tid).unwrap().reasons.is_hot());
}

#[test]
fn cost_profile_overrides_drive_decide_codegen_gates() {
    let asn = r#"
        CostGateMod DEFINITIONS AUTOMATIC TAGS ::= BEGIN
            -- 2 fused fields (saved_reads = 1) + 5 variable fields => root_cnt = 7.
            -- Default gate requires saved_reads >= 2 OR coverage >= 1/3 (2*3 < 7*1 => blocked).
            MostlyVar ::= SEQUENCE {
                f0 INTEGER (0..7),
                f1 BOOLEAN,
                v0 OCTET STRING,
                v1 OCTET STRING,
                v2 OCTET STRING,
                v3 OCTET STRING,
                v4 OCTET STRING
            }
        END
    "#;
    let compiled = compile_sources(&[("cost_gate.asn", asn)], &CompilerConfig::default())
        .expect("compile CostGateMod");
    let tables = compiled.tables.as_view();

    let default_prof = CodegenProfile::parse("unroll = auto").expect("default profile");
    let default_cfg = CodegenConfig {
        rule: CodegenRule::Uper,
        roots: vec!["MostlyVar".to_owned()],
        profile: default_prof,
        ..CodegenConfig::default()
    };
    let plan_default =
        crate::codegen::plan_codegen(&tables, &default_cfg).expect("plan default");
    let ir = RuleIrView::new(&tables, CodegenRule::Uper);
    let mv_tid = find_tid(&ir, &plan_default.model, "MostlyVar");
    assert_eq!(
        plan_default.decisions.decision(mv_tid).unwrap().tier,
        ExecTier::TableVm,
        "default CostModel must block MostlyVar at cold gain gate"
    );

    let tuned_prof = CodegenProfile::parse(
        "unroll = auto\ncost.min_bit_window_saved_reads = 1\ncost.min_bit_window_coverage_ratio = 1/4",
    )
    .expect("tuned profile");
    assert_eq!(tuned_prof.cost.min_bit_window_saved_reads, 1);
    assert_eq!(tuned_prof.cost.min_bit_window_coverage_ratio, (1, 4));
    let tuned_cfg = CodegenConfig {
        rule: CodegenRule::Uper,
        roots: vec!["MostlyVar".to_owned()],
        profile: tuned_prof,
        ..CodegenConfig::default()
    };
    let plan_tuned = crate::codegen::plan_codegen(&tables, &tuned_cfg).expect("plan tuned");
    let dec = plan_tuned.decisions.decision(mv_tid).unwrap();
    assert_eq!(
        dec.tier,
        ExecTier::Unrolled,
        "tuned CostModel must unlock MostlyVar into Unrolled"
    );
    assert!(dec.fused_bit_windows().next().is_some());
}

#[test]
fn fixpoint_promotion_is_independent_of_type_id_order() {
    // 1. E2E `decide_codegen`: `LowElem` (declared first => smaller TypeId) has a single
    //    fixed-width field so it never self-promotes via FixedBitWindow, while `HighList`
    //    (larger TypeId) forms a `BatchStruct` candidate that promotes `LowElem` and
    //    activates its `__from_bit_window`/`__to_bit_window` methods.
    let asn = r#"
        FixpointMod DEFINITIONS AUTOMATIC TAGS ::= BEGIN
            LowElem ::= SEQUENCE {
                code INTEGER (0..15)
            }
            HighList ::= SEQUENCE (SIZE(1..16)) OF LowElem
            Root ::= SEQUENCE { items HighList }
        END
    "#;
    let compiled = compile_sources(&[("fixpoint.asn", asn)], &CompilerConfig::default())
        .expect("compile FixpointMod");
    let tables = compiled.tables.as_view();
    let model = build_data_model(
        &tables,
        &ModelConfig {
            rule: CodegenRule::Uper,
            roots: vec!["Root".to_owned()],
            flatten_protocol_ie: false,
            arena_ref_opt_bytes: crate::codegen::DEFAULT_ARENA_REF_OPT_BYTES,
        },
    )
    .expect("build model");
    let ir = RuleIrView::new(&tables, CodegenRule::Uper);
    let low_tid = find_tid(&ir, &model, "LowElem");
    let high_tid = find_tid(&ir, &model, "HighList");
    assert!(
        low_tid.as_u32() < high_tid.as_u32(),
        "test relies on LowElem having a smaller TypeId than HighList"
    );

    let dcfg = DecisionConfig {
        unroll: UnrollPolicy::Auto,
        hot_types: Vec::new(),
        hot_depth: 4,
        api_export: ApiExportPolicy::Roots,
        cost: CostModel::default(),
    };
    let decs = decide_codegen(&model, &ir, &dcfg).expect("decide codegen");
    let low_dec = decs.decision(low_tid).unwrap();
    assert_eq!(low_dec.tier, ExecTier::Unrolled);
    assert!(low_dec.emit_bit_window_methods().is_some());

    // 2. Reverse-TypeId cascade through `resolve_tier_fixpoint` with `hot_depth = 0`:
    //    `InnerLeaf` (smaller TypeId, 1 field so it cannot self-promote) is NOT promoted by
    //    `HotPathPass` (`hot_depth = 0`). `OuterGateBlocked` (larger TypeId) fails the cold
    //    gain gate on its own (`saved_reads = 1 < 2`, `2 * 3 < 7`), but is seeded `HOT`.
    //    Under `unroll = Auto`, the fixpoint loop unlocks `OuterGateBlocked`'s cross-layer
    //    `FixedBitWindow`, cascading `AUTO` promotion back to `InnerLeaf` regardless of TypeId
    //    order.
    let cascade_asn = r#"
        CascadeMod DEFINITIONS AUTOMATIC TAGS ::= BEGIN
            InnerLeaf ::= SEQUENCE {
                a INTEGER (0..7)
            }
            OuterGateBlocked ::= SEQUENCE {
                leaf InnerLeaf,
                c    BOOLEAN,
                v1   OCTET STRING,
                v2   OCTET STRING,
                v3   OCTET STRING,
                v4   OCTET STRING,
                v5   OCTET STRING
            }
        END
    "#;
    let compiled2 = compile_sources(&[("cascade.asn", cascade_asn)], &CompilerConfig::default())
        .expect("compile CascadeMod");
    let tables2 = compiled2.tables.as_view();
    let model2 = build_data_model(
        &tables2,
        &ModelConfig {
            rule: CodegenRule::Uper,
            roots: vec!["OuterGateBlocked".to_owned()],
            flatten_protocol_ie: false,
            arena_ref_opt_bytes: crate::codegen::DEFAULT_ARENA_REF_OPT_BYTES,
        },
    )
    .expect("build cascade model");
    let ir2 = RuleIrView::new(&tables2, CodegenRule::Uper);
    let inner_tid = find_tid(&ir2, &model2, "InnerLeaf");
    let outer_tid = find_tid(&ir2, &model2, "OuterGateBlocked");
    assert!(
        inner_tid.as_u32() < outer_tid.as_u32(),
        "test relies on InnerLeaf having a smaller TypeId than OuterGateBlocked"
    );

    let decs2 = decide_codegen(
        &model2,
        &ir2,
        &DecisionConfig {
            unroll: UnrollPolicy::Auto,
            hot_types: vec!["OuterGateBlocked".to_owned()],
            hot_depth: 0,
            api_export: ApiExportPolicy::Roots,
            cost: CostModel::default(),
        },
    )
    .expect("decide cascade");
    let outer_dec = decs2.decision(outer_tid).unwrap();
    let inner_dec = decs2.decision(inner_tid).unwrap();
    assert_eq!(outer_dec.tier, ExecTier::Unrolled);
    assert!(outer_dec.reasons.is_hot() && outer_dec.reasons.is_auto());
    assert!(outer_dec.fused_bit_windows().next().is_some());
    assert_eq!(
        inner_dec.tier,
        ExecTier::Unrolled,
        "fixpoint must cascade promotion from higher-TypeId HOT parent to lower-TypeId child"
    );
    assert!(inner_dec.reasons.is_auto() && !inner_dec.reasons.is_hot());
}

#[test]
fn rewrite_segment_run_prevents_overlapping_rewrites() {
    let mut segs: Vec<SeqRootSegment> = (0..5).map(SeqRootSegment::SingleMember).collect();
    let first = SparsePreambleRun {
        member_start: 1,
        member_count: 3,
        opt_bit_start: 0,
    };
    assert!(rewrite_segment_run(
        &mut segs,
        1,
        3,
        SeqRootSegment::SparsePreamble(first.clone())
    ));
    assert_eq!(
        segs,
        vec![
            SeqRootSegment::SingleMember(0),
            SeqRootSegment::SparsePreamble(first),
            SeqRootSegment::SingleMember(4),
        ]
    );
    // An overlapping rewrite touching offset 3 must be rejected cleanly without corrupting `segs`.
    let overlapping = SparsePreambleRun {
        member_start: 3,
        member_count: 2,
        opt_bit_start: 2,
    };
    assert!(!rewrite_segment_run(
        &mut segs,
        3,
        2,
        SeqRootSegment::SparsePreamble(overlapping)
    ));
    assert_eq!(segs.len(), 3);
}

#[test]
fn seq_of_loop_body_promotes_small_optional_elem_and_bounded_children() {
    let asn = r#"
        TestMod DEFINITIONS AUTOMATIC TAGS ::= BEGIN
            DeepLeaf ::= SEQUENCE {
                v INTEGER (0..3) OPTIONAL
            }
            MidChild ::= SEQUENCE {
                m1 ENUMERATED { supported } OPTIONAL,
                deep DeepLeaf OPTIONAL
            }
            TooDeep ::= SEQUENCE {
                t INTEGER (0..3) OPTIONAL
            }
            SmallLoopElem ::= SEQUENCE {
                flag1 ENUMERATED { supported } OPTIONAL,
                mid   MidChild OPTIONAL,
                code  INTEGER (0..7) OPTIONAL
            }
            TooLargeElem ::= SEQUENCE {
                f1 INTEGER (0..7) OPTIONAL, f2 INTEGER (0..7) OPTIONAL,
                f3 INTEGER (0..7) OPTIONAL, f4 INTEGER (0..7) OPTIONAL,
                sep1 OCTET STRING,
                f5 INTEGER (0..7) OPTIONAL, f6 INTEGER (0..7) OPTIONAL,
                f7 INTEGER (0..7) OPTIONAL, f8 INTEGER (0..7) OPTIONAL,
                sep2 OCTET STRING,
                f9 INTEGER (0..7) OPTIONAL, f10 INTEGER (0..7) OPTIONAL,
                f11 INTEGER (0..7) OPTIONAL
            }
            SingletonElem ::= SEQUENCE {
                s1 INTEGER (0..7) OPTIONAL
            }
            SmallList     ::= SEQUENCE (SIZE(1..16)) OF SmallLoopElem
            TooLargeList  ::= SEQUENCE (SIZE(1..16)) OF TooLargeElem
            SingletonList ::= SEQUENCE (SIZE(1)) OF SingletonElem
            Root ::= SEQUENCE {
                small     SmallList,
                large     TooLargeList,
                singleton SingletonList,
                unused    TooDeep OPTIONAL
            }
        END
    "#;

    // 1. Both UPER and APER promote SmallLoopElem + MidChild + DeepLeaf (depth 2) in Auto,
    //    while keeping TooLargeElem (> 12 root fields), SingletonElem (SIZE(1)), and Root in TableVm.
    for rule in [CodegenRule::Uper, CodegenRule::Aper] {
        let (compiled, model, decs) = compile_and_decide(
            asn,
            rule,
            &["Root"],
            false,
            UnrollPolicy::Auto,
            &[],
        );
        let tables = compiled.tables.as_view();
        let ir = RuleIrView::new(&tables, rule);
        let root_tid = find_tid(&ir, &model, "Root");
        let small_tid = find_tid(&ir, &model, "SmallLoopElem");
        let mid_tid = find_tid(&ir, &model, "MidChild");
        let deep_tid = find_tid(&ir, &model, "DeepLeaf");
        let large_tid = find_tid(&ir, &model, "TooLargeElem");
        let single_tid = find_tid(&ir, &model, "SingletonElem");

        assert_eq!(decs.tier_of(root_tid), ExecTier::TableVm, "{rule:?}: Root");
        assert_eq!(decs.tier_of(small_tid), ExecTier::Unrolled, "{rule:?}: SmallLoopElem");
        assert_eq!(decs.tier_of(mid_tid), ExecTier::Unrolled, "{rule:?}: MidChild (depth 1)");
        assert_eq!(decs.tier_of(deep_tid), ExecTier::Unrolled, "{rule:?}: DeepLeaf (depth 2)");
        assert_eq!(decs.tier_of(large_tid), ExecTier::TableVm, "{rule:?}: TooLargeElem (>12 fields)");
        assert_eq!(decs.tier_of(single_tid), ExecTier::TableVm, "{rule:?}: SingletonElem (SIZE(1))");

        assert!(
            decs.diagnostics.iter().any(|d| {
                d.activated
                    && matches!(
                        d.kind,
                        OptDiagnosticKind::SeqOfLoopBody {
                            elem_tid,
                            root_fields: 3,
                            promoted_children: 2,
                        } if elem_tid == small_tid
                    )
            }),
            "{rule:?}: expected activated SeqOfLoopBody diagnostic for SmallLoopElem"
        );
    }

    // 2. Pure Table (`UnrollPolicy::None`) must promote nothing.
    let (compiled_pt, model_pt, decs_pt) = compile_and_decide(
        asn,
        CodegenRule::Uper,
        &["Root"],
        false,
        UnrollPolicy::None,
        &[],
    );
    let tables_pt = compiled_pt.tables.as_view();
    let ir_pt = RuleIrView::new(&tables_pt, CodegenRule::Uper);
    assert_eq!(
        decs_pt.tier_of(find_tid(&ir_pt, &model_pt, "SmallLoopElem")),
        ExecTier::TableVm
    );

    // 3. `cost.max_auto_seq_of_elem_fields = 0` cleanly disables P4 while preserving `Auto`.
    let compiled_off = compile_sources(&[("test.asn", asn)], &CompilerConfig::default()).unwrap();
    let tables_off = compiled_off.tables.as_view();
    let mcfg = ModelConfig {
        rule: CodegenRule::Uper,
        roots: vec!["Root".to_owned()],
        flatten_protocol_ie: false,
        arena_ref_opt_bytes: crate::codegen::DEFAULT_ARENA_REF_OPT_BYTES,
    };
    let model_off = build_data_model(&tables_off, &mcfg).unwrap();
    let ir_off = RuleIrView::new(&tables_off, CodegenRule::Uper);
    let cost_off = CostModel {
        max_auto_seq_of_elem_fields: 0,
        ..CostModel::default()
    };
    let decs_off = decide_codegen(
        &model_off,
        &ir_off,
        &DecisionConfig {
            unroll: UnrollPolicy::Auto,
            hot_types: Vec::new(),
            hot_depth: 4,
            api_export: ApiExportPolicy::Roots,
            cost: cost_off,
        },
    )
    .unwrap();
    assert_eq!(
        decs_off.tier_of(find_tid(&ir_off, &model_off, "SmallLoopElem")),
        ExecTier::TableVm
    );
}

#[test]
fn root_envelope_and_auto_choice_promote_envelopes_without_tail_bloat() {
    let asn = r#"
        EnvMod DEFINITIONS AUTOMATIC TAGS ::= BEGIN
            TinySetupArm ::= SEQUENCE {
                param1 INTEGER (0..7),
                param2 BOOLEAN
            }
            TooLargeBodyArm ::= SEQUENCE {
                f1 INTEGER (0..7) OPTIONAL, f2 INTEGER (0..7) OPTIONAL,
                f3 INTEGER (0..7) OPTIONAL, f4 INTEGER (0..7) OPTIONAL,
                s1 OCTET STRING,
                f5 INTEGER (0..7) OPTIONAL, f6 INTEGER (0..7) OPTIONAL,
                f7 INTEGER (0..7) OPTIONAL, f8 INTEGER (0..7) OPTIONAL,
                s2 OCTET STRING,
                f9 INTEGER (0..7) OPTIONAL, f10 INTEGER (0..7) OPTIONAL,
                f11 INTEGER (0..7) OPTIONAL
            }
            SetupChoice ::= CHOICE {
                release NULL,
                setup   TinySetupArm,
                hugeArm TooLargeBodyArm
            }
            ReleaseTailV10 ::= SEQUENCE {
                v10Flag BOOLEAN OPTIONAL
            }
            ReleaseTailV9 ::= SEQUENCE {
                v9Flag BOOLEAN OPTIONAL,
                tail   ReleaseTailV10 OPTIONAL
            }
            MsgBody ::= SEQUENCE {
                rrcId  INTEGER (0..3),
                cfg    SetupChoice OPTIONAL,
                nonCrit ReleaseTailV9 OPTIONAL
            }
            InnerChoice ::= CHOICE {
                msgBody MsgBody,
                spare   NULL
            }
            OuterChoice ::= CHOICE {
                c1 InnerChoice,
                spare NULL
            }
            WrapperPdu ::= SEQUENCE {
                message OuterChoice
            }
            DirectChoicePdu ::= CHOICE {
                initMsg TinySetupArm,
                succMsg BOOLEAN
            }
            ExtOnlyArm ::= SEQUENCE {
                a INTEGER (0..7),
                ...,
                ext1 INTEGER (0..7) OPTIONAL
            }
            LoopChoice ::= CHOICE {
                tiny TinySetupArm,
                ext  ExtOnlyArm
            }
            LoopElem ::= SEQUENCE {
                flag BOOLEAN OPTIONAL,
                ch   LoopChoice OPTIONAL
            }
            LoopList ::= SEQUENCE (SIZE(1..8)) OF LoopElem
            PlainRoot ::= SEQUENCE {
                x     OCTET STRING,
                y     OCTET STRING OPTIONAL,
                items LoopList OPTIONAL
            }
        END
    "#;

    for rule in [CodegenRule::Uper, CodegenRule::Aper] {
        let (compiled, model, decs) = compile_and_decide(
            asn,
            rule,
            &["WrapperPdu", "DirectChoicePdu", "PlainRoot"],
            false,
            UnrollPolicy::Auto,
            &[],
        );
        let tables = compiled.tables.as_view();
        let ir = RuleIrView::new(&tables, rule);

        let wrapper_tid = find_tid(&ir, &model, "WrapperPdu");
        let outer_tid = find_tid(&ir, &model, "OuterChoice");
        let inner_tid = find_tid(&ir, &model, "InnerChoice");
        let body_tid = find_tid(&ir, &model, "MsgBody");
        let setup_choice_tid = find_tid(&ir, &model, "SetupChoice");
        let tiny_arm_tid = find_tid(&ir, &model, "TinySetupArm");
        let huge_arm_tid = find_tid(&ir, &model, "TooLargeBodyArm");
        let tail_v9_tid = find_tid(&ir, &model, "ReleaseTailV9");
        let tail_v10_tid = find_tid(&ir, &model, "ReleaseTailV10");
        let direct_tid = find_tid(&ir, &model, "DirectChoicePdu");
        let plain_tid = find_tid(&ir, &model, "PlainRoot");
        let loop_elem_tid = find_tid(&ir, &model, "LoopElem");
        let loop_choice_tid = find_tid(&ir, &model, "LoopChoice");
        let ext_only_tid = find_tid(&ir, &model, "ExtOnlyArm");

        // P6 promotes wrapper + envelope choices + compact body + root choice;
        // P5 cascades MsgBody -> SetupChoice -> TinySetupArm and LoopElem -> LoopChoice -> TinySetupArm.
        assert_eq!(decs.tier_of(wrapper_tid), ExecTier::Unrolled, "{rule:?}: WrapperPdu");
        assert_eq!(decs.tier_of(outer_tid), ExecTier::Unrolled, "{rule:?}: OuterChoice");
        assert_eq!(decs.tier_of(inner_tid), ExecTier::Unrolled, "{rule:?}: InnerChoice");
        assert_eq!(decs.tier_of(body_tid), ExecTier::Unrolled, "{rule:?}: MsgBody");
        assert_eq!(decs.tier_of(setup_choice_tid), ExecTier::Unrolled, "{rule:?}: SetupChoice");
        assert_eq!(decs.tier_of(tiny_arm_tid), ExecTier::Unrolled, "{rule:?}: TinySetupArm");
        assert_eq!(decs.tier_of(direct_tid), ExecTier::Unrolled, "{rule:?}: DirectChoicePdu");
        assert_eq!(decs.tier_of(loop_elem_tid), ExecTier::Unrolled, "{rule:?}: LoopElem");
        assert_eq!(decs.tier_of(loop_choice_tid), ExecTier::Unrolled, "{rule:?}: LoopChoice");

        // Anti-bloat gates:
        // - P6 skips >12-root-field arm struct (`TooLargeBodyArm`) and chained all-optional release tails;
        // - P5 standalone CHOICE cascade skips extensible arm structs (`ExtOnlyArm`);
        // - Non-envelope `PlainRoot` stays in `TableVm`.
        assert_eq!(decs.tier_of(huge_arm_tid), ExecTier::TableVm, "{rule:?}: TooLargeBodyArm");
        assert_eq!(decs.tier_of(ext_only_tid), ExecTier::TableVm, "{rule:?}: ExtOnlyArm");
        assert_eq!(decs.tier_of(tail_v9_tid), ExecTier::TableVm, "{rule:?}: ReleaseTailV9");
        assert_eq!(decs.tier_of(tail_v10_tid), ExecTier::TableVm, "{rule:?}: ReleaseTailV10");
        assert_eq!(decs.tier_of(plain_tid), ExecTier::TableVm, "{rule:?}: PlainRoot");

        assert!(
            decs.diagnostics.iter().any(|d| {
                d.anchor == wrapper_tid
                    && d.activated
                    && matches!(d.kind, OptDiagnosticKind::RootEnvelope { .. })
            }),
            "{rule:?}: expected activated RootEnvelope diagnostic for WrapperPdu"
        );
        assert!(
            decs.diagnostics.iter().any(|d| {
                d.anchor == direct_tid
                    && d.activated
                    && matches!(d.kind, OptDiagnosticKind::RootEnvelope { .. })
            }),
            "{rule:?}: expected activated RootEnvelope diagnostic for DirectChoicePdu"
        );
    }

    // Pure Table promotes nothing.
    let (compiled_pt, model_pt, decs_pt) = compile_and_decide(
        asn,
        CodegenRule::Uper,
        &["WrapperPdu", "DirectChoicePdu"],
        false,
        UnrollPolicy::None,
        &[],
    );
    let tables_pt = compiled_pt.tables.as_view();
    let ir_pt = RuleIrView::new(&tables_pt, CodegenRule::Uper);
    assert_eq!(decs_pt.tier_of(find_tid(&ir_pt, &model_pt, "WrapperPdu")), ExecTier::TableVm);
    assert_eq!(decs_pt.tier_of(find_tid(&ir_pt, &model_pt, "DirectChoicePdu")), ExecTier::TableVm);

    // `max_auto_root_envelope_depth = 0` cleanly disables P6 while preserving `Auto`.
    let compiled_off = compile_sources(&[("env.asn", asn)], &CompilerConfig::default()).unwrap();
    let tables_off = compiled_off.tables.as_view();
    let model_off = build_data_model(
        &tables_off,
        &ModelConfig {
            rule: CodegenRule::Uper,
            roots: vec!["WrapperPdu".to_owned(), "DirectChoicePdu".to_owned()],
            flatten_protocol_ie: false,
            arena_ref_opt_bytes: crate::codegen::DEFAULT_ARENA_REF_OPT_BYTES,
        },
    )
    .unwrap();
    let ir_off = RuleIrView::new(&tables_off, CodegenRule::Uper);
    let decs_off = decide_codegen(
        &model_off,
        &ir_off,
        &DecisionConfig {
            unroll: UnrollPolicy::Auto,
            hot_types: Vec::new(),
            hot_depth: 4,
            api_export: ApiExportPolicy::Roots,
            cost: CostModel {
                max_auto_root_envelope_depth: 0,
                ..CostModel::default()
            },
        },
    )
    .unwrap();
    assert_eq!(decs_off.tier_of(find_tid(&ir_off, &model_off, "WrapperPdu")), ExecTier::TableVm);
    assert_eq!(
        decs_off.tier_of(find_tid(&ir_off, &model_off, "DirectChoicePdu")),
        ExecTier::TableVm
    );

    // `max_auto_choice_arms = 0` cleanly disables both P5 and P6.
    let decs_no_choice = decide_codegen(
        &model_off,
        &ir_off,
        &DecisionConfig {
            unroll: UnrollPolicy::Auto,
            hot_types: Vec::new(),
            hot_depth: 4,
            api_export: ApiExportPolicy::Roots,
            cost: CostModel {
                max_auto_choice_arms: 0,
                ..CostModel::default()
            },
        },
    )
    .unwrap();
    assert_eq!(
        decs_no_choice.tier_of(find_tid(&ir_off, &model_off, "OuterChoice")),
        ExecTier::TableVm
    );
    assert_eq!(
        decs_no_choice.tier_of(find_tid(&ir_off, &model_off, "DirectChoicePdu")),
        ExecTier::TableVm
    );
}

#[test]
fn seq_opt_phase2_plans_2a_2b_2c_2d_and_verify_decisions_guards_bounds() {
    let asn = r#"
        SeqOptPhase2Mod DEFINITIONS AUTOMATIC TAGS ::= BEGIN
            FlagSup ::= ENUMERATED { supported }
            ExtBw   ::= ENUMERATED { a, b, c, d, ... }
            AllOptLike ::= SEQUENCE {
                flag0 FlagSup OPTIONAL,
                v1    INTEGER (0..7) OPTIONAL,
                v2    INTEGER (0..3) OPTIONAL
            }
            PrefixFusedLike ::= SEQUENCE {
                flag0 FlagSup OPTIONAL,
                ok    BOOLEAN,
                bw    ExtBw
            }
            SeqOfTailLike ::= SEQUENCE {
                flag0 FlagSup OPTIONAL,
                items SEQUENCE (SIZE(1..32)) OF INTEGER (0..7)
            }
        END
    "#;
    let roots = &["AllOptLike", "PrefixFusedLike", "SeqOfTailLike"];

    // 1. UPER: 2A + 2B + 2C + 2D all planned in Phase 2 and attached to `StructBodyPlan::Codegen`.
    let (compiled_u, model_u, mut decs_u) =
        compile_and_decide(asn, CodegenRule::Uper, roots, false, UnrollPolicy::All, &[]);
    let tables_u = compiled_u.tables.as_view();
    let ir_u = RuleIrView::new(&tables_u, CodegenRule::Uper);
    let all_opt_tid = find_tid(&ir_u, &model_u, "AllOptLike");
    let pref_tid = find_tid(&ir_u, &model_u, "PrefixFusedLike");
    let seq_of_tid = find_tid(&ir_u, &model_u, "SeqOfTailLike");

    let StructBodyPlan::Codegen {
        seq_opt: all_opt_plan,
        ..
    } = &decs_u.decision(all_opt_tid).unwrap().struct_plan().unwrap().body
    else {
        panic!("AllOptLike expected StructBodyPlan::Codegen");
    };
    assert!(all_opt_plan.zero_bit_opts.contains(0));
    assert!(!all_opt_plan.zero_bit_opts.contains(1));
    assert_eq!(
        all_opt_plan.all_opt_fast_skip,
        Some(AllOptFastSkipPlan {
            payload_mask: 0b011,
            outline_nonempty_body: false,
        })
    );
    let enc_pack = all_opt_plan
        .uper_encode_pack
        .as_ref()
        .expect("AllOptLike should plan 2C");
    assert_eq!(enc_pack.consumed_segs, 3);
    assert_eq!(enc_pack.prefix_payload_mask, 0b011);
    assert_eq!(enc_pack.rest_payload_mask, 0);

    let StructBodyPlan::Codegen {
        seq_opt: pref_plan, ..
    } = &decs_u.decision(pref_tid).unwrap().struct_plan().unwrap().body
    else {
        panic!("PrefixFusedLike expected StructBodyPlan::Codegen");
    };
    assert!(pref_plan.zero_bit_opts.contains(0));
    assert!(pref_plan.uper_encode_pack.is_some());
    let dec_pref = pref_plan
        .uper_decode_prefix
        .as_ref()
        .expect("PrefixFusedLike should plan 2D");
    assert_eq!(dec_pref.consumed_segs, 3);
    assert!(matches!(
        dec_pref.tail,
        Some(DecodePrefixTail::ExtEnum {
            m_idx: 2,
            root_bits: 2,
            root_count: 4,
            ..
        })
    ));

    let StructBodyPlan::Codegen {
        seq_opt: tail_plan, ..
    } = &decs_u.decision(seq_of_tid).unwrap().struct_plan().unwrap().body
    else {
        panic!("SeqOfTailLike expected StructBodyPlan::Codegen");
    };
    assert!(
        tail_plan
            .uper_encode_pack
            .as_ref()
            .and_then(|p| p.tail_seq_of)
            .is_some()
    );
    assert!(matches!(
        tail_plan
            .uper_decode_prefix
            .as_ref()
            .and_then(|p| p.tail),
        Some(DecodePrefixTail::SeqOfLen {
            m_idx: 1,
            lb: 1,
            len_bits: 5,
            ..
        })
    ));

    // 2. APER: 2A + 2B are planned while UPER-only 2C/2D stay `None`.
    let (compiled_a, model_a, decs_a) =
        compile_and_decide(asn, CodegenRule::Aper, roots, false, UnrollPolicy::All, &[]);
    let tables_a = compiled_a.tables.as_view();
    let ir_a = RuleIrView::new(&tables_a, CodegenRule::Aper);
    let all_opt_a = find_tid(&ir_a, &model_a, "AllOptLike");
    let StructBodyPlan::Codegen {
        seq_opt: aper_plan, ..
    } = &decs_a.decision(all_opt_a).unwrap().struct_plan().unwrap().body
    else {
        panic!("APER AllOptLike expected StructBodyPlan::Codegen");
    };
    assert!(aper_plan.zero_bit_opts.contains(0));
    assert_eq!(
        aper_plan.all_opt_fast_skip,
        Some(AllOptFastSkipPlan {
            payload_mask: 0b011,
            outline_nonempty_body: false,
        })
    );
    assert!(aper_plan.uper_encode_pack.is_none());
    assert!(aper_plan.uper_decode_prefix.is_none());

    // 3. `verify_decisions` rejects corrupted 2B / 2C / 2D plans.
    {
        let mut bad = decs_u.clone();
        if let TypePlanKind::Struct(sp) = &mut bad.types.get_mut(&all_opt_tid).unwrap().plan
            && let StructBodyPlan::Codegen { seq_opt, .. } = &mut sp.body
        {
            seq_opt.all_opt_fast_skip.as_mut().unwrap().payload_mask = 1u64 << 4;
        }
        assert!(verify_decisions(&model_u, &bad).is_err());
    }
    {
        let mut bad = decs_u.clone();
        if let TypePlanKind::Struct(sp) = &mut bad.types.get_mut(&all_opt_tid).unwrap().plan
            && let StructBodyPlan::Codegen { seq_opt, .. } = &mut sp.body
        {
            seq_opt.uper_encode_pack.as_mut().unwrap().max_total_bits = 64;
        }
        assert!(verify_decisions(&model_u, &bad).is_err());
    }
    {
        if let TypePlanKind::Struct(sp) = &mut decs_u.types.get_mut(&pref_tid).unwrap().plan
            && let StructBodyPlan::Codegen { seq_opt, .. } = &mut sp.body
        {
            seq_opt.uper_decode_prefix.as_mut().unwrap().consumed_segs = 99;
        }
        assert!(verify_decisions(&model_u, &decs_u).is_err());
    }
}

#[test]
fn seq_window_2e_nested_leaf_cold_opt_and_reg_window_planning_and_verify() {
    let asn = r#"
        TestMod DEFINITIONS AUTOMATIC TAGS ::= BEGIN
            FlagSup ::= ENUMERATED { supported }
            InnerTm ::= SEQUENCE {
                csi-np FlagSup OPTIONAL,
                csi-adv FlagSup OPTIONAL
            }
            MidMimo ::= SEQUENCE {
                tm9 InnerTm OPTIONAL,
                tm10 InnerTm OPTIONAL
            }
            HeavyItem ::= SEQUENCE {
                a INTEGER (0..255),
                b OCTET STRING (SIZE(1..8))
            }
            HeavyList ::= SEQUENCE (SIZE(1..16)) OF HeavyItem
            BandParam1430Like ::= SEQUENCE {
                dl-mimo MidMimo OPTIONAL,
                ul-256qam FlagSup OPTIONAL,
                cold-a HeavyList OPTIONAL,
                cold-b HeavyList OPTIONAL
            }
            BandParam1530Like ::= SEQUENCE {
                f0 FlagSup OPTIONAL,
                f1 FlagSup OPTIONAL,
                f2 FlagSup OPTIONAL,
                f3 FlagSup OPTIONAL,
                f4 FlagSup OPTIONAL,
                f5 FlagSup OPTIONAL,
                cold-tail HeavyList OPTIONAL
            }
            Root ::= SEQUENCE {
                list1430 SEQUENCE (SIZE(1..64)) OF BandParam1430Like OPTIONAL,
                list1530 SEQUENCE (SIZE(1..64)) OF BandParam1530Like OPTIONAL
            }
        END
    "#;
    let (compiled, model, decs) = compile_and_decide(
        asn,
        CodegenRule::Uper,
        &["Root"],
        false,
        UnrollPolicy::Auto,
        &[],
    );
    let tables = compiled.tables.as_view();
    let ir = RuleIrView::new(&tables, CodegenRule::Uper);

    let bp14_tid = find_tid(&ir, &model, "BandParam1430Like");
    let bp15_tid = find_tid(&ir, &model, "BandParam1530Like");

    // 1. BandParam1430Like: depth-2 NestedLeaf + ColdOptOutline + 2E + 2C + RegWindowElemInfo + InlineHint::Normal.
    let bp14_dec = decs.decision(bp14_tid).unwrap();
    assert_eq!(bp14_dec.tier, ExecTier::Unrolled);
    assert_eq!(bp14_dec.decode_inline, InlineHint::Normal);
    assert_eq!(bp14_dec.encode_inline, InlineHint::Normal);
    let bp14_sp = bp14_dec.struct_plan().unwrap();
    assert_eq!(
        bp14_sp.emit_reg_window_methods,
        Some(RegWindowElemInfo {
            max_bits: 10, // 4 preamble + 2 MidMimo + 2 tm9 + 2 tm10
            min_bits: 4,
        })
    );
    let StructBodyPlan::Codegen {
        seq_opt: bp14_opt, ..
    } = &bp14_sp.body
    else {
        panic!("BandParam1430Like must be Codegen");
    };
    let cold14 = bp14_opt
        .cold_opt_outline
        .as_ref()
        .expect("BandParam1430Like must plan ColdOptOutlinePlan");
    assert_eq!(cold14.first_cold_member, 2);
    assert_eq!(cold14.cold_members, vec![2, 3]);
    assert_eq!(cold14.cold_opt_mask, 0b0011);
    assert!(
        bp14_opt.uper_decode_prefix.is_none(),
        "2D must be mutually exclusive with 2E"
    );
    let win14 = bp14_opt
        .uper_decode_window
        .as_ref()
        .expect("BandParam1430Like must plan 2E UperDecodeWindowPlan");
    assert_eq!(win14.max_bits, 10);
    assert_eq!(win14.min_bits, 4);
    assert!(matches!(
        win14.items.first(),
        Some(RegWindowItem::NestedLeaf { m_idx: 0, is_opt: true, leaf })
            if leaf.max_bits == 6 && leaf.items.len() == 2
    ));
    let pack14 = bp14_opt
        .uper_encode_pack
        .as_ref()
        .expect("BandParam1430Like must plan 2C with NestedLeaf");
    assert_eq!(pack14.max_total_bits, 10);
    assert!(matches!(
        pack14.items.first(),
        Some(EncodePackItem::NestedLeaf { m_idx: 0, is_opt: true, .. })
    ));

    // 2. BandParam1530Like: 6 zero-bit flags + 1 cold heavy tail -> 7-bit RegWindowElemInfo.
    let bp15_dec = decs.decision(bp15_tid).unwrap();
    assert_eq!(bp15_dec.tier, ExecTier::Unrolled);
    assert_eq!(bp15_dec.decode_inline, InlineHint::Normal);
    let bp15_sp = bp15_dec.struct_plan().unwrap();
    assert_eq!(
        bp15_sp.emit_reg_window_methods,
        Some(RegWindowElemInfo {
            max_bits: 7,
            min_bits: 7,
        })
    );
    let StructBodyPlan::Codegen {
        seq_opt: bp15_opt, ..
    } = &bp15_sp.body
    else {
        panic!("BandParam1530Like must be Codegen");
    };
    assert_eq!(
        bp15_opt.cold_opt_outline.as_ref().unwrap().cold_opt_mask,
        0b000_0001
    );
    assert_eq!(bp15_opt.uper_decode_window.as_ref().unwrap().max_bits, 7);

    // 3. `verify_decisions` catches corrupted 2E / ColdOptOutline / emit_reg_window_methods invariants.
    {
        let mut bad = decs.clone();
        if let TypePlanKind::Struct(sp) = &mut bad.types.get_mut(&bp14_tid).unwrap().plan
            && let StructBodyPlan::Codegen { seq_opt, .. } = &mut sp.body
        {
            seq_opt.uper_decode_window.as_mut().unwrap().max_bits = 57;
        }
        assert!(verify_decisions(&model, &bad).is_err());
    }
    {
        let mut bad = decs.clone();
        if let TypePlanKind::Struct(sp) = &mut bad.types.get_mut(&bp14_tid).unwrap().plan
            && let StructBodyPlan::Codegen { seq_opt, .. } = &mut sp.body
        {
            seq_opt.cold_opt_outline.as_mut().unwrap().first_cold_member = 0;
        }
        assert!(verify_decisions(&model, &bad).is_err());
    }
    {
        let mut bad = decs.clone();
        if let TypePlanKind::Struct(sp) = &mut bad.types.get_mut(&bp14_tid).unwrap().plan {
            sp.emit_reg_window_methods = Some(RegWindowElemInfo {
                max_bits: MAX_REG_WINDOW_ELEM_BITS + 1,
                min_bits: 4,
            });
        }
        assert!(verify_decisions(&model, &bad).is_err());
    }
}

