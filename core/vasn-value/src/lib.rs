//! `vasn-value`: `#![no_std]` + `alloc` flat arena [`ValueTree`] with full [`BitSpan`] provenance.
//!
//! Intentionally separated from [`vasn_ir`] so production `#![no_std]` codecs never pull in
//! heap allocation or tracing metadata via Cargo feature unification (see `AGENTS.md §2`, `§5`).
//!
//! Public API ergonomics and clarity come first here — backed by a compact flat arena layout
//! and monotonic 16-byte [`BitSpanEntry`] records supporting $O(\log N)$ bit-offset lookup via
//! [`ValueTree::find_bit`] for `vasn-tracer` and `vasn-desktop`.

#![no_std]

extern crate alloc;

pub mod builder;
pub mod span;
pub mod tree;
pub mod view;

/// Re-exported `vasn-ir` schema version associated with value provenance nodes.
pub const VALUE_IR_SCHEMA_VERSION: u32 = vasn_ir::IR_SCHEMA_VERSION;

pub use builder::ValueBuilder;
pub use span::{BitSpan, BitSpanEntry, NodeId, SpanError, SpanRole};
pub use tree::{BitHit, ByteRange, ChildRange, SpanRange, ValueKind, ValueNode, ValueTree};
pub use view::{
    AncestorsIter, ChoiceView, ChildrenIter, DecodeErrorView, EnumValue, NodeView, OpenTypeView,
    OwnSpansIter, UnknownExtView,
};

#[cfg(test)]
mod tests {
    use alloc::string::String;
    use alloc::vec;
    use alloc::vec::Vec;
    use core::mem::{align_of, size_of};

    use vasn_ir::{DebugMeta, MemberId, StrId, StrSpan, TypeId};

    use super::*;

    /// Lightweight helper for building a borrowed [`DebugMeta`] in `#![no_std]` unit tests.
    struct TestMetaBuilder {
        strings: String,
        str_spans: Vec<StrSpan>,
        type_names: Vec<StrId>,
        type_modules: Vec<StrId>,
        member_names: Vec<StrId>,
    }

    impl TestMetaBuilder {
        fn new() -> Self {
            Self {
                strings: String::new(),
                str_spans: Vec::new(),
                type_names: Vec::new(),
                type_modules: Vec::new(),
                member_names: Vec::new(),
            }
        }

        fn push_str(&mut self, s: &str) -> StrId {
            let offset = self.strings.len() as u32;
            let len = s.len() as u32;
            let id = StrId::new(self.str_spans.len() as u32);
            self.strings.push_str(s);
            self.str_spans.push(StrSpan { offset, len });
            id
        }

        fn add_type(&mut self, name: &str, module: &str) -> TypeId {
            let id = TypeId::new(self.type_names.len() as u32);
            let name_id = self.push_str(name);
            let mod_id = self.push_str(module);
            self.type_names.push(name_id);
            self.type_modules.push(mod_id);
            id
        }

        fn add_member(&mut self, name: &str) -> MemberId {
            let id = MemberId::new(self.member_names.len() as u32);
            let name_id = self.push_str(name);
            self.member_names.push(name_id);
            id
        }

        fn as_debug_meta(&self) -> DebugMeta<'_> {
            DebugMeta {
                strings: &self.strings,
                str_spans: &self.str_spans,
                type_names: &self.type_names,
                type_modules: &self.type_modules,
                member_names: &self.member_names,
                enum_names: &[],
                ioc_set_names: &[],
                ioc_key_names: &[],
            }
        }
    }

    #[test]
    fn value_crate_supports_no_std_alloc_and_links_ir() {
        let versions = vec![VALUE_IR_SCHEMA_VERSION, vasn_ir::IR_SCHEMA_VERSION];
        assert_eq!(versions, [3, 3]);
    }

    #[test]
    fn span_and_node_id_layouts_and_primitives() {
        assert_eq!(size_of::<NodeId>(), 4);
        assert_eq!(size_of::<BitSpan>(), 8);
        assert_eq!(size_of::<BitSpanEntry>(), 16);
        assert_eq!(align_of::<BitSpanEntry>(), 4);

        let n = NodeId::new(42);
        assert!(n.is_valid());
        assert_eq!(n.as_u32(), 42);
        assert_eq!(n.index(), 42);
        assert!(!NodeId::INVALID.is_valid());
        assert_eq!(NodeId::default(), NodeId::INVALID);
        assert_eq!(NodeId::from(7), NodeId::new(7));

        let empty = BitSpan::EMPTY;
        assert!(empty.is_empty());
        assert!(!empty.contains(0));
        assert_eq!(empty.end_bit(), 0);

        let a = BitSpan::new(8, 12);
        let b = BitSpan::new(24, 4);
        assert!(!a.is_empty());
        assert_eq!(a.end_bit(), 20);
        assert_eq!(a.checked_end_bit(), Some(20));
        assert!(!a.contains(7));
        assert!(a.contains(8));
        assert!(a.contains(19));
        assert!(!a.contains(20));

        assert_eq!(empty.union(a), a);
        assert_eq!(a.union(empty), a);
        assert_eq!(a.union(b), BitSpan::new(8, 20));
        assert_eq!(b.union(a), BitSpan::new(8, 20));

        // Near u32::MAX overflow safety
        let near_max = BitSpan::new(u32::MAX - 2, 2);
        assert_eq!(near_max.checked_end_bit(), Some(u32::MAX));
        assert!(near_max.contains(u32::MAX - 2));
        assert!(near_max.contains(u32::MAX - 1));
        assert!(!near_max.contains(u32::MAX));

        let overflowing = BitSpan::new(u32::MAX - 1, 4);
        assert_eq!(overflowing.checked_end_bit(), None);
        assert_eq!(overflowing.end_bit(), u32::MAX);
    }

    #[test]
    fn span_role_strings_and_discriminants() {
        let expected: &[(u8, SpanRole, &str, &str, bool)] = &[
            (0, SpanRole::Value, "value", "value", false),
            (1, SpanRole::PreambleBitmap, "opt_bitmap", "opt_bitmap", true),
            (2, SpanRole::ExtensionMarker, "ext_marker", "ext_marker", true),
            (3, SpanRole::ExtBitmapLength, "ext_bitmap_length", "length", true),
            (4, SpanRole::ExtBitmap, "ext_bitmap", "ext_bitmap", true),
            (5, SpanRole::ChoiceIndex, "choice_index", "choice_index", true),
            (6, SpanRole::LengthDeterminant, "length", "length", true),
            (7, SpanRole::AlignmentPadding, "align_pad", "align_pad", true),
            (8, SpanRole::OpenTypeLength, "open_type_length", "open_type_length", true),
            (9, SpanRole::FragmentLength, "fragment_length", "length", true),
            (10, SpanRole::TrailingPduPadding, "pdu_pad", "pdu_pad", true),
        ];

        for &(raw, role, as_str, json_kind, overhead) in expected {
            assert_eq!(role.as_u8(), raw);
            assert_eq!(SpanRole::try_from_u8(raw), Some(role));
            assert_eq!(role.as_str(), as_str);
            assert_eq!(role.vasn_json_kind(), json_kind);
            assert_eq!(role.is_overhead(), overhead);
        }
        assert_eq!(SpanRole::try_from_u8(11), None);
    }

    #[test]
    fn s1ap_like_multi_level_tree_navigation_and_every_bit_lookup() {
        // Build DebugMeta mirroring an S1AP S1SetupRequest PDU (see docs/vasn-json-spec.md §4.1).
        let mut mb = TestMetaBuilder::new();
        let t_s1ap_pdu = mb.add_type("S1AP-PDU", "S1AP-PDU-Descriptions");
        let t_init_msg = mb.add_type("InitiatingMessage", "S1AP-PDU-Descriptions");
        let t_proc_code = mb.add_type("ProcedureCode", "S1AP-CommonDataTypes");
        let t_crit = mb.add_type("Criticality", "S1AP-CommonDataTypes");
        let t_open_type = mb.add_type("OPEN-TYPE", "S1AP-PDU-Descriptions");
        let t_s1_setup_req = mb.add_type("S1SetupRequest", "S1AP-PDU-Contents");
        let t_ie_list = mb.add_type("ProtocolIE-Container", "S1AP-Containers");
        let t_ie_field = mb.add_type("ProtocolIE-Field", "S1AP-Containers");
        let t_ie_id = mb.add_type("ProtocolIE-ID", "S1AP-CommonDataTypes");
        let t_global_enb_id = mb.add_type("Global-ENB-ID", "S1AP-IEs");
        let t_plmn = mb.add_type("PLMNidentity", "S1AP-IEs");
        let t_enb_id = mb.add_type("ENB-ID", "S1AP-IEs");
        let t_macro_enb_id = mb.add_type("MacroENB-ID", "S1AP-IEs");
        let t_enb_name = mb.add_type("ENBname", "S1AP-IEs");

        let m_initiating = mb.add_member("initiatingMessage");
        let m_proc_code = mb.add_member("procedureCode");
        let m_criticality = mb.add_member("criticality");
        let m_value = mb.add_member("value");
        let m_protocol_ies = mb.add_member("protocolIEs");
        let m_id = mb.add_member("id");
        let m_plmn = mb.add_member("pLMNidentity");
        let m_enb_id = mb.add_member("eNB-ID");
        let m_macro_enb_id = mb.add_member("macroENB-ID");

        let meta = mb.as_debug_meta();

        // Construct a realistic APER-aligned bit layout covering [0..160) = 20 bytes:
        // [0..1)     S1AP-PDU            ExtensionMarker (0)
        // [1..3)     S1AP-PDU            ChoiceIndex (0 = initiatingMessage)
        // [3..8)     procedureCode       AlignmentPadding (5 bits -> byte 1)
        // [8..16)    procedureCode       Value (17 = id-S1Setup)
        // [16..18)   criticality         Value (0 = reject)
        // [18..24)   init.value          AlignmentPadding (6 bits -> byte 3)
        // [24..32)   init.value          OpenTypeLength (16 octets)
        // [32..33)   S1SetupRequest      ExtensionMarker (0)
        // [33..34)   S1SetupRequest      PreambleBitmap (optional field bitmap)
        // [34..40)   protocolIEs         AlignmentPadding (6 bits -> byte 5)
        // [40..56)   protocolIEs         LengthDeterminant (count = 3)
        // --- IE 0 (id = 59, Global-ENB-ID) ---
        // [56..72)   ie0.id              Value (59)
        // [72..74)   ie0.criticality     Value (0 = reject)
        // [74..80)   ie0.value           AlignmentPadding (6 bits -> byte 10)
        // [80..88)   ie0.value           OpenTypeLength (6 octets)
        // [88..89)   Global-ENB-ID       ExtensionMarker (0)
        // [89..90)   Global-ENB-ID       PreambleBitmap (0 = no optional iE-Extensions)
        // [90..96)   pLMNidentity        AlignmentPadding (6 bits -> byte 12)
        // [96..120)  pLMNidentity        Value (02F839)
        // [120..121) eNB-ID              ExtensionMarker (0)
        // [121..122) eNB-ID              ChoiceIndex (0 = macroENB-ID)
        // [122..142) macroENB-ID         Value (20 bits: 0x12345 << 4 = [0x12, 0x34, 0x50])
        // [142..144) ie0.value           TrailingPduPadding (2 bits open-type pad -> byte 18)
        // --- IE 1 (id = 60, ENBname) ---
        // [144..152) enb_name            Value ("e") (simplified 1-byte IE for concise bit range)
        // --- IE 2 (id = 9999, unresolved OpenType) ---
        // [152..156) ie2.value           Value (raw 4 bits / unresolved)
        // --- Outer PDU trailing pad ---
        // [156..160) S1AP-PDU            TrailingPduPadding (4 bits -> byte 20)

        let mut b = ValueBuilder::with_capacity(24, 32, 32, 16);

        let root_pdu = b.begin_choice(t_s1ap_pdu, MemberId::INVALID);
        b.record_span(root_pdu, 0, 1, SpanRole::ExtensionMarker);
        b.record_span(root_pdu, 1, 2, SpanRole::ChoiceIndex);

        let init_msg = b.begin_sequence(t_init_msg, m_initiating);

        let proc_code = b.push_int(t_proc_code, m_proc_code, 17);
        b.record_span(proc_code, 3, 5, SpanRole::AlignmentPadding);
        b.record_span(proc_code, 8, 8, SpanRole::Value);

        let init_crit = b.push_enum(t_crit, m_criticality, 0, 0, false);
        b.record_span(init_crit, 16, 2, SpanRole::Value);

        let init_val_ot = b.begin_open_type(t_open_type, m_value);
        b.record_span(init_val_ot, 18, 6, SpanRole::AlignmentPadding);
        b.record_span(init_val_ot, 24, 8, SpanRole::OpenTypeLength);

        let s1_setup_req = b.begin_sequence(t_s1_setup_req, MemberId::INVALID);
        b.record_span(s1_setup_req, 32, 1, SpanRole::ExtensionMarker);
        b.record_span(s1_setup_req, 33, 1, SpanRole::PreambleBitmap);

        let ie_list = b.begin_sequence_of(t_ie_list, m_protocol_ies);
        b.record_span(ie_list, 34, 6, SpanRole::AlignmentPadding);
        b.record_span(ie_list, 40, 16, SpanRole::LengthDeterminant);

        // IE 0: id=59, Global-ENB-ID
        let ie0 = b.begin_sequence(t_ie_field, MemberId::INVALID);
        let ie0_id = b.push_int(t_ie_id, m_id, 59);
        b.record_span(ie0_id, 56, 16, SpanRole::Value);
        let ie0_crit = b.push_enum(t_crit, m_criticality, 0, 0, false);
        b.record_span(ie0_crit, 72, 2, SpanRole::Value);

        let ie0_val_ot = b.begin_open_type(t_open_type, m_value);
        b.record_span(ie0_val_ot, 74, 6, SpanRole::AlignmentPadding);
        b.record_span(ie0_val_ot, 80, 8, SpanRole::OpenTypeLength);

        let global_enb = b.begin_sequence(t_global_enb_id, MemberId::INVALID);
        b.record_span(global_enb, 88, 1, SpanRole::ExtensionMarker);
        b.record_span(global_enb, 89, 1, SpanRole::PreambleBitmap);

        let plmn = b.push_octet_string(t_plmn, m_plmn, &[0x02, 0xF8, 0x39], None);
        b.record_span(plmn, 90, 6, SpanRole::AlignmentPadding);
        b.record_span(plmn, 96, 24, SpanRole::Value);

        let enb_id_choice = b.begin_choice(t_enb_id, m_enb_id);
        b.record_span(enb_id_choice, 120, 1, SpanRole::ExtensionMarker);
        b.record_span(enb_id_choice, 121, 1, SpanRole::ChoiceIndex);

        let macro_enb_id = b.push_bit_string(
            t_macro_enb_id,
            m_macro_enb_id,
            &[0x12, 0x34, 0x50],
            20,
            None,
        );
        b.record_span(macro_enb_id, 122, 20, SpanRole::Value);
        b.finish_choice(enb_id_choice, 0, false, macro_enb_id);

        b.finish_sequence(global_enb, &[plmn, enb_id_choice], 0, &[]);
        b.record_span(ie0_val_ot, 142, 2, SpanRole::TrailingPduPadding);
        b.finish_open_type(
            ie0_val_ot,
            Some(global_enb),
            &[0x00, 0x02, 0xF8, 0x39, 0x04, 0x8D, 0x14],
            56,
        );
        b.finish_sequence(ie0, &[ie0_id, ie0_crit, ie0_val_ot], 0, &[]);

        // IE 1: ENBname CharString
        let ie1 = b.begin_sequence(t_ie_field, MemberId::INVALID);
        let ie1_id = b.push_int(t_ie_id, m_id, 60);
        let ie1_crit = b.push_enum(t_crit, m_criticality, 1, 1, false);
        let ie1_name = b.push_str(t_enb_name, m_value, "eNodeB-01");
        b.record_span(ie1_name, 144, 8, SpanRole::Value);
        b.finish_sequence(ie1, &[ie1_id, ie1_crit, ie1_name], 0, &[]);

        // IE 2: unresolved OpenType (id = 9999)
        let ie2 = b.begin_sequence(t_ie_field, MemberId::INVALID);
        let ie2_id = b.push_int(t_ie_id, m_id, 9999);
        let ie2_crit = b.push_enum(t_crit, m_criticality, 1, 1, false);
        let ie2_val_ot = b.push_open_type(t_open_type, m_value, None, &[0x40, 0x01, 0xFF], 24);
        b.record_span(ie2_val_ot, 152, 4, SpanRole::Value);
        b.finish_sequence(ie2, &[ie2_id, ie2_crit, ie2_val_ot], 0, &[]);

        b.finish_sequence_of(ie_list, &[ie0, ie1, ie2]);
        b.finish_sequence(s1_setup_req, &[ie_list], 0, &[]);
        b.finish_open_type(init_val_ot, Some(s1_setup_req), &[0xAA, 0xBB], 16);
        b.finish_sequence(init_msg, &[proc_code, init_crit, init_val_ot], 0, &[]);
        b.finish_choice(root_pdu, 0, false, init_msg);

        // Interleaved trailing PDU padding owned by the root node!
        b.record_span(root_pdu, 156, 4, SpanRole::TrailingPduPadding);

        let tree = b.build(Some(root_pdu), 160).expect("valid S1AP tree");
        assert_eq!(tree.validate_spans(), Ok(()));
        assert!(tree.has_complete_coverage());
        assert_eq!(tree.total_bits(), 160);
        assert_eq!(tree.total_bytes(), 20);

        // Ergonomic top-down field_by_name traversal
        let root = tree.root().expect("root exists");
        assert_eq!(root.id(), root_pdu);
        assert_eq!(root.parent(), None);
        assert_eq!(root.type_name(&meta), Some("S1AP-PDU"));
        assert_eq!(root.type_module(&meta), Some("S1AP-PDU-Descriptions"));
        assert_eq!(root.member_name(&meta), None);
        assert_eq!(root.total_span(), BitSpan::new(0, 160));

        // Root has 3 own atomic spans (leading ExtensionMarker + ChoiceIndex, plus trailing TrailingPduPadding!)
        let root_roles: Vec<SpanRole> = root.atomic_spans().map(|s| s.role).collect();
        assert_eq!(
            root_roles,
            vec![
                SpanRole::ExtensionMarker,
                SpanRole::ChoiceIndex,
                SpanRole::TrailingPduPadding,
            ]
        );
        let root_roles_rev: Vec<SpanRole> = root.atomic_spans().rev().map(|s| s.role).collect();
        assert_eq!(
            root_roles_rev,
            vec![
                SpanRole::TrailingPduPadding,
                SpanRole::ChoiceIndex,
                SpanRole::ExtensionMarker,
            ]
        );

        let init = root
            .field_by_name(&meta, "initiatingMessage")
            .expect("initiatingMessage");
        assert_eq!(init.type_name(&meta), Some("InitiatingMessage"));
        assert_eq!(init.total_span(), BitSpan::new(3, 153));
        assert_eq!(
            init.field_by_name(&meta, "procedureCode")
                .and_then(|v| v.as_i128()),
            Some(17)
        );
        assert_eq!(
            init.field_by_name(&meta, "criticality")
                .and_then(|v| v.as_enum()),
            Some(EnumValue {
                value: 0,
                wire_index: 0,
                is_extension: false,
            })
        );

        let setup_req = init
            .field_by_name(&meta, "value")
            .and_then(|ot| ot.as_open_type())
            .and_then(|ot| ot.resolved)
            .expect("resolved S1SetupRequest");
        assert_eq!(setup_req.type_name(&meta), Some("S1SetupRequest"));
        let ies = setup_req
            .field_by_name(&meta, "protocolIEs")
            .expect("protocolIEs");
        assert_eq!(ies.children().len(), 3);
        assert_eq!(ies.child_count(), 3);

        // IE 0 deep lookup
        let ie0_view = ies.child(0).expect("ie0");
        assert_eq!(ie0_view.field_by_name(&meta, "id").unwrap().as_i128(), Some(59));
        let ie0_ot = ie0_view
            .field_by_name(&meta, "value")
            .expect("ie0.value");
        // Verify interleaved spans on ie0_ot: AlignmentPadding, OpenTypeLength, TrailingPduPadding
        let ie0_ot_roles: Vec<SpanRole> = ie0_ot.atomic_spans().map(|s| s.role).collect();
        assert_eq!(
            ie0_ot_roles,
            vec![
                SpanRole::AlignmentPadding,
                SpanRole::OpenTypeLength,
                SpanRole::TrailingPduPadding,
            ]
        );
        let global_enb_view = ie0_ot.as_open_type().unwrap().resolved.unwrap();
        assert_eq!(
            global_enb_view
                .field_by_name(&meta, "pLMNidentity")
                .and_then(|v| v.as_bytes()),
            Some(&[0x02, 0xF8, 0x39][..])
        );
        let macro_view = global_enb_view
            .field_by_name(&meta, "eNB-ID")
            .and_then(|c| c.field_by_name(&meta, "macroENB-ID"))
            .expect("macroENB-ID");
        assert_eq!(macro_view.as_bits(), Some((&[0x12, 0x34, 0x50][..], 20)));
        assert_eq!(macro_view.total_span(), BitSpan::new(122, 20));

        // IE 1 CharString
        let ie1_view = ies.child(1).expect("ie1");
        assert_eq!(
            ie1_view
                .field_by_name(&meta, "value")
                .and_then(|v| v.as_str()),
            Some("eNodeB-01")
        );

        // IE 2 unresolved OpenType
        let ie2_ot = ies
            .child(2)
            .unwrap()
            .field_by_name(&meta, "value")
            .unwrap()
            .as_open_type()
            .unwrap();
        assert!(ie2_ot.resolved.is_none());
        assert_eq!(ie2_ot.raw_bytes, &[0x40, 0x01, 0xFF]);
        assert_eq!(ie2_ot.bit_len, 24);

        // Exhaustive O(log N) find_bit test across EVERY SINGLE BIT OFFSET 0..160!
        for bit in 0..160u32 {
            let hit = tree
                .find_bit(bit)
                .unwrap_or_else(|| panic!("expected hit at bit {bit}"));
            assert!(hit.entry().contains(bit));
            let (expected_node, expected_role) = match bit {
                0 => (root_pdu, SpanRole::ExtensionMarker),
                1..=2 => (root_pdu, SpanRole::ChoiceIndex),
                3..=7 => (proc_code, SpanRole::AlignmentPadding),
                8..=15 => (proc_code, SpanRole::Value),
                16..=17 => (init_crit, SpanRole::Value),
                18..=23 => (init_val_ot, SpanRole::AlignmentPadding),
                24..=31 => (init_val_ot, SpanRole::OpenTypeLength),
                32 => (s1_setup_req, SpanRole::ExtensionMarker),
                33 => (s1_setup_req, SpanRole::PreambleBitmap),
                34..=39 => (ie_list, SpanRole::AlignmentPadding),
                40..=55 => (ie_list, SpanRole::LengthDeterminant),
                56..=71 => (ie0_id, SpanRole::Value),
                72..=73 => (ie0_crit, SpanRole::Value),
                74..=79 => (ie0_val_ot, SpanRole::AlignmentPadding),
                80..=87 => (ie0_val_ot, SpanRole::OpenTypeLength),
                88 => (global_enb, SpanRole::ExtensionMarker),
                89 => (global_enb, SpanRole::PreambleBitmap),
                90..=95 => (plmn, SpanRole::AlignmentPadding),
                96..=119 => (plmn, SpanRole::Value),
                120 => (enb_id_choice, SpanRole::ExtensionMarker),
                121 => (enb_id_choice, SpanRole::ChoiceIndex),
                122..=141 => (macro_enb_id, SpanRole::Value),
                142..=143 => (ie0_val_ot, SpanRole::TrailingPduPadding),
                144..=151 => (ie1_name, SpanRole::Value),
                152..=155 => (ie2_val_ot, SpanRole::Value),
                156..=159 => (root_pdu, SpanRole::TrailingPduPadding),
                _ => unreachable!(),
            };
            assert_eq!(hit.node().id(), expected_node, "node mismatch at bit {bit}");
            assert_eq!(hit.role(), expected_role, "role mismatch at bit {bit}");
        }
        assert!(tree.find_bit(160).is_none());
        assert!(tree.find_bit(u32::MAX).is_none());

        // Ancestor chain from macroENB-ID (bit 130) all the way up to S1AP-PDU root
        let hit_macro = tree.find_bit(130).expect("hit inside macroENB-ID");
        let ancestor_ids: Vec<NodeId> = hit_macro.ancestors().map(|n| n.id()).collect();
        assert_eq!(
            ancestor_ids,
            vec![
                macro_enb_id,
                enb_id_choice,
                global_enb,
                ie0_val_ot,
                ie0,
                ie_list,
                s1_setup_req,
                init_val_ot,
                init_msg,
                root_pdu,
            ]
        );
        let ancestor_types: Vec<Option<&str>> =
            hit_macro.ancestors().map(|n| n.type_name(&meta)).collect();
        assert_eq!(
            ancestor_types,
            vec![
                Some("MacroENB-ID"),
                Some("ENB-ID"),
                Some("Global-ENB-ID"),
                Some("OPEN-TYPE"),
                Some("ProtocolIE-Field"),
                Some("ProtocolIE-Container"),
                Some("S1SetupRequest"),
                Some("OPEN-TYPE"),
                Some("InitiatingMessage"),
                Some("S1AP-PDU"),
            ]
        );
    }

    #[test]
    fn all_value_kinds_bigint_containing_oid_and_unknown_extensions() {
        let mut mb = TestMetaBuilder::new();
        let t_root = mb.add_type("AllKindsSeq", "TestMod");
        let t_bool = mb.add_type("Flag", "TestMod");
        let t_bigint = mb.add_type("HugeInt", "TestMod");
        let t_enum = mb.add_type("FutureMode", "TestMod");
        let t_null = mb.add_type("EmptyNull", "TestMod");
        let t_oid = mb.add_type("AlgoOid", "TestMod");
        let t_bit_wrap = mb.add_type("BitWrapper", "TestMod");
        let t_oct_wrap = mb.add_type("OctWrapper", "TestMod");
        let t_inner_int = mb.add_type("InnerInt", "TestMod");
        let t_choice = mb.add_type("ExtChoice", "TestMod");
        let t_unk = mb.add_type("UnknownExt", "TestMod");

        let m_flag = mb.add_member("flag");
        let m_huge = mb.add_member("huge");
        let m_mode = mb.add_member("futureMode");
        let m_null = mb.add_member("emptyNull");
        let m_oid = mb.add_member("algoOid");
        let m_bits = mb.add_member("bitWrap");
        let m_octs = mb.add_member("octWrap");
        let m_choice = mb.add_member("extChoice");
        let meta = mb.as_debug_meta();

        let mut b = ValueBuilder::new();
        let seq = b.begin_sequence(t_root, MemberId::INVALID);
        b.record_span(seq, 0, 1, SpanRole::ExtensionMarker);

        let n_bool = b.push_bool(t_bool, m_flag, true);
        b.record_span(n_bool, 1, 1, SpanRole::Value);

        // 256-bit positive BigInt outside i128 (0x01 followed by 31 zero bytes = 2^248)
        let mut big_bytes = [0u8; 32];
        big_bytes[0] = 0x01;
        big_bytes[31] = 0x7F;
        let n_big = b.push_big_int(t_bigint, m_huge, &big_bytes);
        b.record_span(n_big, 2, 16, SpanRole::Value);

        // Unknown ENUMERATED extension (ext_index = 4)
        let n_enum = b.push_enum(t_enum, m_mode, 4, 4, true);
        b.record_span(n_enum, 18, 1, SpanRole::ExtensionMarker);
        b.record_span(n_enum, 19, 7, SpanRole::Value);

        // Zero-bit NULL anchored at bit 26
        let n_null = b.push_null(t_null, m_null);
        b.record_span(n_null, 26, 0, SpanRole::Value);

        let n_oid = b.push_oid(t_oid, m_oid, "1.2.840.113549.1.1.1");
        b.record_span(n_oid, 26, 8, SpanRole::Value);

        // BIT STRING (CONTAINING InnerInt)
        let inner_from_bits = b.push_int(t_inner_int, MemberId::INVALID, -999_999_999_999);
        b.record_span(inner_from_bits, 34, 12, SpanRole::Value);
        let n_bits = b.push_bit_string(t_bit_wrap, m_bits, &[0xAB, 0xC0], 12, Some(inner_from_bits));

        // OCTET STRING (CONTAINING InnerInt)
        let inner_from_octs = b.push_int(t_inner_int, MemberId::INVALID, 123_456);
        b.record_span(inner_from_octs, 46, 16, SpanRole::Value);
        let n_octs = b.push_octet_string(t_oct_wrap, m_octs, &[0x01, 0xE2], Some(inner_from_octs));

        // CHOICE with unknown extension alternative
        let unk_choice_alt = b.push_unknown_extension(t_unk, MemberId::INVALID, 3, &[0xA0, 0x12], 16);
        b.record_span(unk_choice_alt, 62, 16, SpanRole::Value);
        let n_choice = b.push_choice(t_choice, m_choice, 3, true, unk_choice_alt);

        // SEQUENCE trailing unknown extension additions ($unknownExtensions)
        b.record_span(seq, 78, 7, SpanRole::ExtBitmapLength);
        b.record_span(seq, 85, 2, SpanRole::ExtBitmap);
        let unk_ext = b.push_unknown_extension(t_unk, MemberId::INVALID, 1, &[0x80], 8);
        b.record_span(unk_ext, 87, 8, SpanRole::Value);

        b.finish_sequence(
            seq,
            &[n_bool, n_big, n_enum, n_null, n_oid, n_bits, n_octs, n_choice],
            2,
            &[unk_ext],
        );

        let tree = b.build(Some(seq), 95).expect("valid tree");
        assert!(tree.has_complete_coverage());

        let root = tree.root().unwrap();
        assert_eq!(root.field_by_name(&meta, "flag").unwrap().as_bool(), Some(true));
        assert_eq!(
            root.field_by_name(&meta, "huge").unwrap().as_big_int_bytes(),
            Some(&big_bytes[..])
        );
        assert_eq!(
            root.field_by_name(&meta, "futureMode").unwrap().as_enum(),
            Some(EnumValue {
                value: 4,
                wire_index: 4,
                is_extension: true,
            })
        );

        let null_v = root.field_by_name(&meta, "emptyNull").unwrap();
        assert!(null_v.is_null());
        assert_eq!(null_v.total_span(), BitSpan::new(26, 0));
        assert_eq!(null_v.atomic_spans().count(), 0);

        assert_eq!(
            root.field_by_name(&meta, "algoOid").unwrap().as_oid(),
            Some("1.2.840.113549.1.1.1")
        );

        let bit_v = root.field_by_name(&meta, "bitWrap").unwrap();
        assert_eq!(bit_v.as_bits(), Some((&[0xAB, 0xC0][..], 12)));
        assert_eq!(bit_v.containing().unwrap().as_i128(), Some(-999_999_999_999));
        assert_eq!(bit_v.containing().unwrap().parent(), Some(bit_v));

        let oct_v = root.field_by_name(&meta, "octWrap").unwrap();
        assert_eq!(oct_v.as_bytes(), Some(&[0x01, 0xE2][..]));
        assert_eq!(oct_v.containing().unwrap().as_i128(), Some(123_456));
        assert_eq!(oct_v.containing().unwrap().parent(), Some(oct_v));

        let choice_v = root
            .field_by_name(&meta, "extChoice")
            .unwrap()
            .as_choice()
            .unwrap();
        assert_eq!(choice_v.alt_index, 3);
        assert!(choice_v.is_extension);
        assert_eq!(
            choice_v.child.as_unknown_extension(),
            Some(UnknownExtView {
                ext_index: 3,
                raw_bytes: &[0xA0, 0x12],
                bit_len: 16,
            })
        );

        assert_eq!(root.unknown_ext_bitmap_len(), Some(2));
        let unk_list: Vec<UnknownExtView<'_>> = root
            .unknown_extensions()
            .map(|u| u.as_unknown_extension().unwrap())
            .collect();
        assert_eq!(
            unk_list,
            vec![UnknownExtView {
                ext_index: 1,
                raw_bytes: &[0x80],
                bit_len: 8,
            }]
        );
        assert_eq!(root.unknown_extensions().next().unwrap().parent(), Some(root));
    }

    #[test]
    fn validate_spans_rejects_overlap_non_monotonic_empty_overflow_oob_and_invalid_node() {
        // 1. Overlapping spans (partial overlap)
        let mut b = ValueBuilder::new();
        let n0 = b.push_int(TypeId::new(0), MemberId::INVALID, 1);
        let n1 = b.push_int(TypeId::new(0), MemberId::INVALID, 2);
        b.record_span(n0, 0, 8, SpanRole::Value);
        b.record_span(n1, 6, 4, SpanRole::Value);
        assert_eq!(
            b.build(Some(n0), 16),
            Err(SpanError::Overlap {
                index: 1,
                prev_end: 8,
                curr_start: 6,
            })
        );

        // 2. Overlapping spans (same start_bit)
        let mut b = ValueBuilder::new();
        let n0 = b.push_int(TypeId::new(0), MemberId::INVALID, 1);
        b.record_span(n0, 4, 4, SpanRole::Value);
        b.record_span(n0, 4, 2, SpanRole::AlignmentPadding);
        assert_eq!(
            b.build(Some(n0), 16),
            Err(SpanError::Overlap {
                index: 1,
                prev_end: 8,
                curr_start: 4,
            })
        );

        // 3. Non-monotonic spans (curr_start < prev_start)
        let mut b = ValueBuilder::new();
        let n0 = b.push_int(TypeId::new(0), MemberId::INVALID, 1);
        b.record_span(n0, 8, 4, SpanRole::Value);
        b.record_span(n0, 2, 4, SpanRole::Value);
        assert_eq!(
            b.build(Some(n0), 16),
            Err(SpanError::NonMonotonic {
                index: 1,
                prev_start: 8,
                curr_start: 2,
            })
        );

        // 4. Out of bounds (end_bit > total_bits)
        let mut b = ValueBuilder::new();
        let n0 = b.push_int(TypeId::new(0), MemberId::INVALID, 1);
        b.record_span(n0, 4, 8, SpanRole::Value);
        assert_eq!(
            b.build(Some(n0), 10),
            Err(SpanError::OutOfBounds {
                index: 0,
                end_bit: 12,
                total_bits: 10,
            })
        );

        // 5. Invalid NodeId on span
        let mut b = ValueBuilder::new();
        let n0 = b.push_int(TypeId::new(0), MemberId::INVALID, 1);
        b.record_span(NodeId::new(99), 0, 4, SpanRole::Value);
        assert_eq!(
            b.build(Some(n0), 8),
            Err(SpanError::InvalidNodeId {
                index: 0,
                node_id: NodeId::new(99),
            })
        );

        // 6. Invalid root NodeId
        let b = ValueBuilder::new();
        assert_eq!(
            b.build(Some(NodeId::new(0)), 0),
            Err(SpanError::InvalidNodeId {
                index: usize::MAX,
                node_id: NodeId::new(0),
            })
        );

        // 7. Empty span & u32 overflow via manual ValueTree::from_parts
        let node = ValueNode {
            id: NodeId::new(0),
            parent: None,
            type_id: TypeId::new(0),
            member_id: MemberId::INVALID,
            total_span: BitSpan::EMPTY,
            own_spans: SpanRange::EMPTY,
            kind: ValueKind::Null,
        };
        let tree_empty_span = ValueTree::from_parts(
            Some(NodeId::new(0)),
            16,
            vec![node],
            vec![BitSpanEntry::new(4, 0, NodeId::new(0), SpanRole::Value)],
            vec![],
            vec![],
        );
        assert_eq!(
            tree_empty_span.validate_spans(),
            Err(SpanError::EmptySpan {
                index: 0,
                start_bit: 4,
            })
        );

        let tree_overflow = ValueTree::from_parts(
            Some(NodeId::new(0)),
            u32::MAX,
            vec![node],
            vec![BitSpanEntry::new(u32::MAX - 2, 10, NodeId::new(0), SpanRole::Value)],
            vec![],
            vec![],
        );
        assert_eq!(
            tree_overflow.validate_spans(),
            Err(SpanError::Overflow {
                index: 0,
                start_bit: u32::MAX - 2,
                bit_len: 10,
            })
        );
    }

    #[test]
    fn find_bit_handles_gaps_and_empty_trees() {
        let empty = ValueTree::empty();
        assert_eq!(empty.validate_spans(), Ok(()));
        assert!(empty.has_complete_coverage());
        assert!(empty.find_bit(0).is_none());

        let mut b = ValueBuilder::new();
        let n0 = b.push_int(TypeId::new(0), MemberId::INVALID, 10);
        let n1 = b.push_int(TypeId::new(0), MemberId::INVALID, 20);
        b.record_span(n0, 2, 4, SpanRole::Value); // [2..6)
        b.record_span(n1, 10, 4, SpanRole::Value); // [10..14)
        let tree = b.build(Some(n0), 16).expect("valid tree with gaps");

        assert!(!tree.has_complete_coverage());
        assert!(tree.find_bit(0).is_none());
        assert!(tree.find_bit(1).is_none());
        assert_eq!(tree.find_bit(2).unwrap().node().id(), n0);
        assert_eq!(tree.find_bit(5).unwrap().node().id(), n0);
        assert!(tree.find_bit(6).is_none());
        assert!(tree.find_bit(9).is_none());
        assert_eq!(tree.find_bit(10).unwrap().node().id(), n1);
        assert_eq!(tree.find_bit(13).unwrap().node().id(), n1);
        assert!(tree.find_bit(14).is_none());
    }
}
