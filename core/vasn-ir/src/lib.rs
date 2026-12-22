//! `vasn-ir`: Zero-dependency, `#![no_std]` static intermediate representation for `vasn`.
//!
//! Defines the shared, cache-friendly `#[repr(C)]` type/member tables, constraint metadata,
//! and Information Object Class (IOC) dispatch structures consumed by `vasn-codec-aper`,
//! `vasn-codec-uper`, `vasn-compiler`, and `vasn-tracer` (see `AGENTS.md §2`).
//!
//! By default this crate compiles in strict `#![no_std]` mode with zero heap allocation.
//! Enabling the optional `alloc` feature exposes [`OwnedIrTables`], [`OwnedIocTables`], and
//! [`OwnedDebugMeta`] for in-memory construction by `vasn-compiler` and `vasn-tracer`.

#![no_std]

#[cfg(feature = "alloc")]
extern crate alloc;

pub mod cold;
pub mod hot;
pub mod ids;
pub mod ioc;
pub mod tables;
pub mod validate;

/// Semantic version of the `vasn-ir` binary table layout.
pub const IR_SCHEMA_VERSION: u32 = 2;

pub use cold::{DebugMeta, StrSpan};
pub use hot::{
    AlphabetCompactFlags, AlphabetEntry, AperRegime, AperTypeDesc, EmitMode, EnumValueEntry,
    ExtGroupEntry, ExtGroupFlags, MemberEntry, MemberFlags, NO_DEFAULT_OR_IOC, NO_EXT_GROUP,
    NO_PAYLOAD, PREAMBLE_BITS_OVERFLOW, StorageRepr, TagClass, TypeFlags, TypeKind, UperRegime,
    UperTypeDesc, WideRangeEntry, pack_canonical_tag,
};
pub use ids::{AlphabetId, ExtGroupId, IocSetId, MemberId, ModuleId, StrId, TypeId, WideRangeId};
pub use ioc::{
    IocDispatchKind, IocLookupResult, IocSetEntry, IocTables, NO_CRITICALITIES, NO_DECL_RANK,
    NO_PRESENCE, PRESENCE_CONDITIONAL, PRESENCE_MANDATORY, PRESENCE_OPTIONAL,
};
pub use tables::IrTables;
pub use validate::{IrValidationError, IrValidator};

#[cfg(feature = "alloc")]
pub use cold::OwnedDebugMeta;
#[cfg(feature = "alloc")]
pub use ioc::OwnedIocTables;
#[cfg(feature = "alloc")]
pub use tables::OwnedIrTables;

#[cfg(test)]
mod tests {
    use core::mem::{align_of, size_of};

    use super::*;

    #[test]
    fn ir_schema_version_is_two() {
        assert_eq!(IR_SCHEMA_VERSION, 2);
    }

    #[test]
    fn hot_and_ioc_struct_layouts_match_frozen_contracts() {
        assert_eq!(size_of::<TypeId>(), 4);
        assert_eq!(size_of::<MemberId>(), 4);
        assert_eq!(size_of::<IocSetId>(), 4);
        assert_eq!(size_of::<ExtGroupId>(), 4);
        assert_eq!(size_of::<ModuleId>(), 4);
        assert_eq!(size_of::<StrId>(), 4);
        assert_eq!(size_of::<WideRangeId>(), 4);
        assert_eq!(size_of::<AlphabetId>(), 4);

        assert_eq!(size_of::<MemberEntry>(), 16);
        assert_eq!(align_of::<MemberEntry>(), 4);

        assert_eq!(size_of::<AperTypeDesc>(), 32);
        assert_eq!(align_of::<AperTypeDesc>(), 8);

        assert_eq!(size_of::<UperTypeDesc>(), 32);
        assert_eq!(align_of::<UperTypeDesc>(), 8);

        assert_eq!(size_of::<WideRangeEntry>(), 32);
        assert!(align_of::<WideRangeEntry>() >= 8);

        assert_eq!(size_of::<ExtGroupEntry>(), 16);
        assert_eq!(align_of::<ExtGroupEntry>(), 4);

        assert_eq!(size_of::<EnumValueEntry>(), 16);
        assert_eq!(align_of::<EnumValueEntry>(), 8);

        assert_eq!(size_of::<AlphabetEntry>(), 16);
        assert_eq!(align_of::<AlphabetEntry>(), 4);

        assert_eq!(size_of::<IocSetEntry>(), 24);
        assert_eq!(align_of::<IocSetEntry>(), 4);

        assert_eq!(size_of::<StrSpan>(), 8);
        assert_eq!(align_of::<StrSpan>(), 4);
    }

    #[test]
    fn id_wrappers_validity_and_ordering() {
        let valid = TypeId::new(7);
        assert!(valid.is_valid());
        assert_eq!(valid.as_u32(), 7);
        assert_eq!(valid.index(), 7);

        assert!(!TypeId::INVALID.is_valid());
        assert_eq!(TypeId::default(), TypeId::INVALID);
        assert!(valid < TypeId::INVALID);
        assert_eq!(MemberId::from(3), MemberId::new(3));
        assert!(!IocSetId::INVALID.is_valid());
        assert!(!ExtGroupId::INVALID.is_valid());
        assert!(!ModuleId::INVALID.is_valid());
        assert!(!StrId::INVALID.is_valid());
        assert!(!WideRangeId::INVALID.is_valid());
        assert!(!AlphabetId::INVALID.is_valid());
    }

    #[test]
    fn enum_discriminant_roundtrips_and_canonical_tag_order() {
        for raw in 0..=24u8 {
            let k = TypeKind::try_from_u8(raw).expect("valid TypeKind");
            assert_eq!(k.as_u8(), raw);
        }
        assert!(TypeKind::try_from_u8(25).is_none());

        for raw in 0..=12u8 {
            let r = AperRegime::try_from_u8(raw).expect("valid AperRegime");
            assert_eq!(r.as_u8(), raw);
        }
        assert!(AperRegime::try_from_u8(13).is_none());

        for raw in 0..=9u8 {
            let r = UperRegime::try_from_u8(raw).expect("valid UperRegime");
            assert_eq!(r.as_u8(), raw);
        }
        assert!(UperRegime::try_from_u8(10).is_none());

        for raw in 0..=4u8 {
            assert_eq!(StorageRepr::try_from_u8(raw).unwrap().as_u8(), raw);
        }
        assert!(StorageRepr::try_from_u8(5).is_none());

        for raw in 0..=1u8 {
            assert_eq!(EmitMode::try_from_u8(raw).unwrap().as_u8(), raw);
        }
        assert!(EmitMode::try_from_u8(2).is_none());

        for raw in 0..=3u8 {
            assert_eq!(IocDispatchKind::try_from_u8(raw).unwrap().as_u8(), raw);
        }
        assert!(IocDispatchKind::try_from_u8(4).is_none());

        // X.680 §8.6 tag ordering: UNIVERSAL < APPLICATION < CONTEXT < PRIVATE
        let u = pack_canonical_tag(TagClass::UNIVERSAL, 16);
        let a = pack_canonical_tag(TagClass::APPLICATION, 0);
        let c0 = pack_canonical_tag(TagClass::CONTEXT, 0);
        let c1 = pack_canonical_tag(TagClass::CONTEXT, 1);
        let p = pack_canonical_tag(TagClass::PRIVATE, 0);
        assert!(u < a && a < c0 && c0 < c1 && c1 < p);
    }

    #[test]
    fn wide_range_bit_width_and_aper_max_octets() {
        // S1AP BitRate ::= INTEGER (0..10000000000) -> 34 UPER bits, 5 APER max_octets
        let bitrate = WideRangeEntry {
            lb: 0,
            ub: 10_000_000_000,
        };
        assert_eq!(bitrate.span(), 10_000_000_000);
        assert_eq!(bitrate.range(), Some(10_000_000_001));
        assert_eq!(bitrate.uper_bit_width(), 34);
        assert_eq!(bitrate.aper_max_octets(), 5);

        // X.691 §13.2.6 a): INTEGER (0..65536) -> 17 bits, 3 max_octets
        let over_64k = WideRangeEntry { lb: 0, ub: 65_536 };
        assert_eq!(over_64k.uper_bit_width(), 17);
        assert_eq!(over_64k.aper_max_octets(), 3);

        // INTEGER (0..4294967295) -> 32 bits, 4 max_octets
        let u32_full = WideRangeEntry {
            lb: 0,
            ub: u32::MAX as i128,
        };
        assert_eq!(u32_full.uper_bit_width(), 32);
        assert_eq!(u32_full.aper_max_octets(), 4);

        // Single-value range
        let single = WideRangeEntry { lb: -42, ub: -42 };
        assert_eq!(single.span(), 0);
        assert_eq!(single.range(), Some(1));
        assert_eq!(single.uper_bit_width(), 0);
        assert_eq!(single.aper_max_octets(), 1);
    }

    #[test]
    fn ioc_lookups_dense_simd_u16_sorted_i64_and_empty() {
        let sets = [
            // Set 0: DenseLut base=10, count=4, extensible=true, with hole at key=12
            IocSetEntry {
                kind: IocDispatchKind::DenseLut.as_u8(),
                extensible: 1,
                key_member_offset: -2,
                _pad: 0,
                base_or_keys_start: 10,
                types_start: 0,
                count: 4,
                criticalities_start: 0,
            },
            // Set 1: SimdSoaU16 keys=[1, 59, 60, 105], extensible=false
            IocSetEntry {
                kind: IocDispatchKind::SimdSoaU16.as_u8(),
                extensible: 0,
                key_member_offset: -2,
                _pad: 0,
                base_or_keys_start: 0,
                types_start: 4,
                count: 4,
                criticalities_start: 4,
            },
            // Set 2: SortedI64 keys=[-100, 0, 1_000_000_000_000], extensible=true
            IocSetEntry {
                kind: IocDispatchKind::SortedI64.as_u8(),
                extensible: 1,
                key_member_offset: -1,
                _pad: 0,
                base_or_keys_start: 0,
                types_start: 8,
                count: 3,
                criticalities_start: NO_CRITICALITIES,
            },
            // Set 3: Empty non-extensible
            IocSetEntry {
                kind: IocDispatchKind::Empty.as_u8(),
                extensible: 0,
                key_member_offset: 0,
                _pad: 0,
                base_or_keys_start: 0,
                types_start: 0,
                count: 0,
                criticalities_start: NO_CRITICALITIES,
            },
        ];

        let keys_u16 = [1u16, 59, 60, 105];
        let keys_i64 = [-100i64, 0, 1_000_000_000_000];
        let types = [
            // DenseLut (10..14)
            TypeId::new(100),
            TypeId::new(101),
            TypeId::INVALID,
            TypeId::new(103),
            // SimdSoaU16
            TypeId::new(200),
            TypeId::new(201),
            TypeId::new(202),
            TypeId::new(203),
            // SortedI64
            TypeId::new(300),
            TypeId::new(301),
            TypeId::new(302),
        ];
        let criticalities = [0u8, 1, 2, 0, 0, 1, 2, 0];

        let ioc = IocTables {
            sets: &sets,
            keys_u16: &keys_u16,
            keys_i64: &keys_i64,
            types: &types,
            criticalities: &criticalities,
            presences: &[],
            decl_ranks: &[],
        };

        // DenseLut checks
        assert_eq!(
            ioc.lookup_with_criticality(IocSetId::new(0), 10),
            (IocLookupResult::Matched(TypeId::new(100)), Some(0))
        );
        assert_eq!(
            ioc.lookup_with_criticality(IocSetId::new(0), 11),
            (IocLookupResult::Matched(TypeId::new(101)), Some(1))
        );
        assert_eq!(
            ioc.lookup(IocSetId::new(0), 12),
            IocLookupResult::UnknownExtensible
        );
        assert_eq!(
            ioc.lookup(IocSetId::new(0), 13),
            IocLookupResult::Matched(TypeId::new(103))
        );
        assert_eq!(
            ioc.lookup(IocSetId::new(0), 9),
            IocLookupResult::UnknownExtensible
        );
        assert_eq!(
            ioc.lookup(IocSetId::new(0), 14),
            IocLookupResult::UnknownExtensible
        );
        assert_eq!(
            ioc.lookup(IocSetId::new(0), -1),
            IocLookupResult::UnknownExtensible
        );

        // SimdSoaU16 checks (including direct slice access for vasn-simd)
        assert_eq!(
            ioc.keys_u16_slice(IocSetId::new(1)),
            Some(&[1u16, 59, 60, 105][..])
        );
        assert_eq!(
            ioc.lookup_with_criticality(IocSetId::new(1), 59),
            (IocLookupResult::Matched(TypeId::new(201)), Some(1))
        );
        assert_eq!(
            ioc.lookup(IocSetId::new(1), 105),
            IocLookupResult::Matched(TypeId::new(203))
        );
        assert_eq!(
            ioc.lookup(IocSetId::new(1), 58),
            IocLookupResult::UnknownReject
        );
        assert_eq!(
            ioc.lookup(IocSetId::new(1), 70_000),
            IocLookupResult::UnknownReject
        );
        assert_eq!(
            ioc.lookup(IocSetId::new(1), -5),
            IocLookupResult::UnknownReject
        );

        // SortedI64 checks
        assert_eq!(
            ioc.lookup(IocSetId::new(2), -100),
            IocLookupResult::Matched(TypeId::new(300))
        );
        assert_eq!(
            ioc.lookup(IocSetId::new(2), 1_000_000_000_000),
            IocLookupResult::Matched(TypeId::new(302))
        );
        assert_eq!(
            ioc.lookup(IocSetId::new(2), 42),
            IocLookupResult::UnknownExtensible
        );

        // Empty & invalid set checks
        assert_eq!(
            ioc.lookup(IocSetId::new(3), 0),
            IocLookupResult::UnknownReject
        );
        assert_eq!(
            ioc.lookup(IocSetId::INVALID, 0),
            IocLookupResult::UnknownReject
        );
        assert_eq!(
            ioc.lookup(IocSetId::new(99), 0),
            IocLookupResult::UnknownReject
        );
    }

    #[test]
    fn validator_accepts_rich_valid_schema_and_debug_meta() {
        // Types:
        // 0: BOOLEAN
        // 1: INTEGER (0..10_000_000_000) -> WideRangeId(0)
        // 2: ENUMERATED { reject(0), ignore(1), notify(2) }
        // 3: VisibleString with AlphabetId(0)
        // 4: OpenType bound to IocSetId(0)
        // 5: SEQUENCE { root0: T0, ext_group0: [T1 OPTIONAL] }
        // 6: SEQUENCE OF T5
        let mut aper_t0 = AperTypeDesc::new_primitive(TypeKind::Boolean, AperRegime::None);
        aper_t0.fixed_bit_width = 1;
        let mut uper_t0 = UperTypeDesc::new_primitive(TypeKind::Boolean, UperRegime::None);
        uper_t0.fixed_bit_width = 1;

        let mut aper_t1 =
            AperTypeDesc::new_primitive(TypeKind::Integer, AperRegime::IndefiniteAligned);
        aper_t1.payload_start = 0; // WideRangeId(0)
        aper_t1.bit_width = 5;
        let mut uper_t1 =
            UperTypeDesc::new_primitive(TypeKind::Integer, UperRegime::ConstrainedBitField);
        uper_t1.payload_start = 0; // WideRangeId(0)
        uper_t1.bit_width = 34;

        let mut aper_t2 =
            AperTypeDesc::new_primitive(TypeKind::Enumerated, AperRegime::ConstrainedBitField);
        aper_t2.payload_start = 0;
        aper_t2.payload_count = 3;
        aper_t2.range_or_ub = 3;
        aper_t2.bit_width = 2;
        let mut uper_t2 =
            UperTypeDesc::new_primitive(TypeKind::Enumerated, UperRegime::ConstrainedBitField);
        uper_t2.payload_start = 0;
        uper_t2.payload_count = 3;
        uper_t2.range_or_ub = 3;
        uper_t2.bit_width = 2;

        let mut aper_t3 =
            AperTypeDesc::new_primitive(TypeKind::VisibleString, AperRegime::VariableConstrained);
        aper_t3.payload_start = 0; // AlphabetId(0)
        aper_t3.bit_width = 8;
        let mut uper_t3 =
            UperTypeDesc::new_primitive(TypeKind::VisibleString, UperRegime::VariableConstrained);
        uper_t3.payload_start = 0;
        uper_t3.bit_width = 6;
        uper_t3.flags = TypeFlags::COMPACT_ALPHA;

        let mut aper_t4 = AperTypeDesc::new_primitive(TypeKind::OpenType, AperRegime::None);
        aper_t4.payload_start = 0; // IocSetId(0)
        let mut uper_t4 = UperTypeDesc::new_primitive(TypeKind::OpenType, UperRegime::None);
        uper_t4.payload_start = 0;

        let mut aper_t5 = AperTypeDesc::new_primitive(TypeKind::Sequence, AperRegime::None);
        aper_t5.payload_start = 0;
        aper_t5.payload_count = 1;
        aper_t5.ext_count = 1;
        aper_t5.flags = TypeFlags::EXTENSIBLE;
        let mut uper_t5 = UperTypeDesc::new_primitive(TypeKind::Sequence, UperRegime::None);
        uper_t5.payload_start = 0;
        uper_t5.payload_count = 1;
        uper_t5.ext_count = 1;
        uper_t5.flags = TypeFlags::EXTENSIBLE;

        let mut aper_t6 =
            AperTypeDesc::new_primitive(TypeKind::SequenceOf, AperRegime::VariableConstrained);
        aper_t6.payload_start = 5; // element TypeId(5)
        aper_t6.storage_repr = StorageRepr::StaticCapVec.as_u8();
        aper_t6.static_cap = 16;
        let mut uper_t6 =
            UperTypeDesc::new_primitive(TypeKind::SequenceOf, UperRegime::VariableConstrained);
        uper_t6.payload_start = 5;
        uper_t6.storage_repr = StorageRepr::StaticCapVec.as_u8();
        uper_t6.static_cap = 16;

        let aper_types = [
            aper_t0, aper_t1, aper_t2, aper_t3, aper_t4, aper_t5, aper_t6,
        ];
        let uper_types = [
            uper_t0, uper_t1, uper_t2, uper_t3, uper_t4, uper_t5, uper_t6,
        ];

        let members = [
            MemberEntry {
                type_id: TypeId::new(0),
                default_or_ioc: NO_DEFAULT_OR_IOC,
                tag_canonical: pack_canonical_tag(TagClass::CONTEXT, 0),
                flags: MemberFlags::NONE,
                ext_group_idx: NO_EXT_GROUP,
            },
            MemberEntry {
                type_id: TypeId::new(1),
                default_or_ioc: NO_DEFAULT_OR_IOC,
                tag_canonical: pack_canonical_tag(TagClass::CONTEXT, 1),
                flags: MemberFlags::OPTIONAL
                    | MemberFlags::EXT_ADDITION
                    | MemberFlags::EXT_GROUP_START,
                ext_group_idx: 0,
            },
        ];

        let ext_groups = [ExtGroupEntry {
            member_start: 1,
            member_count: 1,
            version: 16,
            preamble_bits: 1,
            flags: ExtGroupFlags::HAS_VERSION | ExtGroupFlags::ALL_OPTIONAL,
            _pad: 0,
        }];

        let enum_values = [
            EnumValueEntry {
                value: 0,
                wire_index: 0,
                is_extension: 0,
                _pad: [0; 3],
            },
            EnumValueEntry {
                value: 1,
                wire_index: 1,
                is_extension: 0,
                _pad: [0; 3],
            },
            EnumValueEntry {
                value: 2,
                wire_index: 2,
                is_extension: 0,
                _pad: [0; 3],
            },
        ];

        let wide_ranges = [WideRangeEntry {
            lb: 0,
            ub: 10_000_000_000,
        }];

        let alphabet_chars = [b'-' as u32, b'.' as u32, b'A' as u32, b'z' as u32];
        let alphabets = [AlphabetEntry {
            chars_start: 0,
            char_count: 4,
            aper_bits: 2,
            uper_bits: 2,
            compacted: AlphabetCompactFlags::APER | AlphabetCompactFlags::UPER,
            _pad: 0,
            max_code: b'z' as u32,
        }];

        let ioc_sets = [IocSetEntry {
            kind: IocDispatchKind::SimdSoaU16.as_u8(),
            extensible: 1,
            key_member_offset: -2,
            _pad: 0,
            base_or_keys_start: 0,
            types_start: 0,
            count: 2,
            criticalities_start: 0,
        }];
        let ioc_keys_u16 = [17u16, 59];
        let ioc_types = [TypeId::new(5), TypeId::new(1)];
        let ioc_crits = [0u8, 1];
        let ioc = IocTables {
            sets: &ioc_sets,
            keys_u16: &ioc_keys_u16,
            keys_i64: &[],
            types: &ioc_types,
            criticalities: &ioc_crits,
            presences: &[],
            decl_ranks: &[],
        };

        let root_types = [TypeId::new(6)];

        let strings = "FlagBitRateCritNameOpenSeqListModAflagbitRaterejectignorenotifyIEs";
        let str_spans = [
            StrSpan { offset: 0, len: 4 },  // 0: Flag
            StrSpan { offset: 4, len: 7 },  // 1: BitRate
            StrSpan { offset: 11, len: 4 }, // 2: Crit
            StrSpan { offset: 15, len: 4 }, // 3: Name
            StrSpan { offset: 19, len: 4 }, // 4: Open
            StrSpan { offset: 23, len: 3 }, // 5: Seq
            StrSpan { offset: 26, len: 4 }, // 6: List
            StrSpan { offset: 30, len: 4 }, // 7: ModA
            StrSpan { offset: 34, len: 4 }, // 8: flag
            StrSpan { offset: 38, len: 7 }, // 9: bitRate
            StrSpan { offset: 45, len: 6 }, // 10: reject
            StrSpan { offset: 51, len: 6 }, // 11: ignore
            StrSpan { offset: 57, len: 6 }, // 12: notify
            StrSpan { offset: 63, len: 3 }, // 13: IEs
        ];
        let type_names = [
            StrId::new(0),
            StrId::new(1),
            StrId::new(2),
            StrId::new(3),
            StrId::new(4),
            StrId::new(5),
            StrId::new(6),
        ];
        let type_modules = [StrId::new(7); 7];
        let member_names = [StrId::new(8), StrId::new(9)];
        let enum_names = [StrId::new(10), StrId::new(11), StrId::new(12)];
        let ioc_set_names = [StrId::new(13)];
        let debug = DebugMeta {
            strings,
            str_spans: &str_spans,
            type_names: &type_names,
            type_modules: &type_modules,
            member_names: &member_names,
            enum_names: &enum_names,
            ioc_set_names: &ioc_set_names,
            ioc_key_names: &[],
        };

        let tables = IrTables {
            schema_version: IR_SCHEMA_VERSION,
            aper_types: &aper_types,
            uper_types: &uper_types,
            members: &members,
            ext_groups: &ext_groups,
            enum_values: &enum_values,
            wide_ranges: &wide_ranges,
            alphabets: &alphabets,
            alphabet_chars: &alphabet_chars,
            ioc,
            root_types: &root_types,
            debug: Some(debug),
        };

        assert_eq!(IrValidator::validate(&tables), Ok(()));
        assert_eq!(debug.type_name(TypeId::new(1)), Some("BitRate"));
        assert_eq!(debug.type_module(TypeId::new(5)), Some("ModA"));
        assert_eq!(debug.member_name(MemberId::new(1)), Some("bitRate"));
        assert_eq!(debug.enum_name(2), Some("notify"));
        assert_eq!(debug.ioc_set_name(IocSetId::new(0)), Some("IEs"));
        assert_eq!(debug.type_name(TypeId::INVALID), None);
    }

    #[test]
    fn validator_rejects_corrupt_tables() {
        let b_aper = [AperTypeDesc::new_primitive(
            TypeKind::Boolean,
            AperRegime::None,
        )];
        let b_uper = [UperTypeDesc::new_primitive(
            TypeKind::Boolean,
            UperRegime::None,
        )];

        // 1. Schema version mismatch
        let mut t = IrTables::empty();
        t.schema_version = 99;
        assert_eq!(
            IrValidator::validate(&t),
            Err(IrValidationError::SchemaVersionMismatch {
                expected: IR_SCHEMA_VERSION,
                actual: 99,
            })
        );

        // 2. APER/UPER length mismatch
        let t = IrTables {
            aper_types: &b_aper,
            uper_types: &[],
            ..IrTables::empty()
        };
        assert_eq!(
            IrValidator::validate(&t),
            Err(IrValidationError::TypeTableLengthMismatch {
                aper_len: 1,
                uper_len: 0,
            })
        );

        // 3. APER/UPER parity mismatch
        let u_null = [UperTypeDesc::new_primitive(
            TypeKind::Null,
            UperRegime::None,
        )];
        let t = IrTables {
            aper_types: &b_aper,
            uper_types: &u_null,
            ..IrTables::empty()
        };
        assert_eq!(
            IrValidator::validate(&t),
            Err(IrValidationError::AperUperParityMismatch {
                type_id: TypeId::new(0),
            })
        );

        // 4. Invalid TypeKind
        let mut bad_aper = b_aper;
        let mut bad_uper = b_uper;
        bad_aper[0].kind = 250;
        bad_uper[0].kind = 250;
        let t = IrTables {
            aper_types: &bad_aper,
            uper_types: &bad_uper,
            ..IrTables::empty()
        };
        assert_eq!(
            IrValidator::validate(&t),
            Err(IrValidationError::InvalidTypeKind {
                type_id: TypeId::new(0),
                raw: 250,
            })
        );

        // 5. Member range out of bounds
        let mut seq_aper = [AperTypeDesc::new_primitive(
            TypeKind::Sequence,
            AperRegime::None,
        )];
        let mut seq_uper = [UperTypeDesc::new_primitive(
            TypeKind::Sequence,
            UperRegime::None,
        )];
        seq_aper[0].payload_start = 0;
        seq_aper[0].payload_count = 2;
        seq_uper[0].payload_start = 0;
        seq_uper[0].payload_count = 2;
        let t = IrTables {
            aper_types: &seq_aper,
            uper_types: &seq_uper,
            ..IrTables::empty()
        };
        assert_eq!(
            IrValidator::validate(&t),
            Err(IrValidationError::MemberRangeOutOfBounds {
                start: 0,
                count: 2,
                table_len: 0,
            })
        );

        // 6. Unsorted SimdSoaU16 keys
        let sets = [IocSetEntry {
            kind: IocDispatchKind::SimdSoaU16.as_u8(),
            extensible: 0,
            key_member_offset: -2,
            _pad: 0,
            base_or_keys_start: 0,
            types_start: 0,
            count: 2,
            criticalities_start: NO_CRITICALITIES,
        }];
        let bad_keys = [20u16, 20u16]; // duplicate -> not strictly ascending
        let ioc_types = [TypeId::new(0), TypeId::new(0)];
        let t = IrTables {
            aper_types: &b_aper,
            uper_types: &b_uper,
            ioc: IocTables {
                sets: &sets,
                keys_u16: &bad_keys,
                keys_i64: &[],
                types: &ioc_types,
                criticalities: &[],
                presences: &[],
                decl_ranks: &[],
            },
            ..IrTables::empty()
        };
        assert_eq!(
            IrValidator::validate(&t),
            Err(IrValidationError::IocKeysUnsorted {
                set_id: IocSetId::new(0),
                index: 1,
            })
        );

        // 7. Unsorted SortedI64 keys
        let sets_i64 = [IocSetEntry {
            kind: IocDispatchKind::SortedI64.as_u8(),
            extensible: 0,
            key_member_offset: -1,
            _pad: 0,
            base_or_keys_start: 0,
            types_start: 0,
            count: 2,
            criticalities_start: NO_CRITICALITIES,
        }];
        let bad_i64 = [5i64, -1i64];
        let t = IrTables {
            aper_types: &b_aper,
            uper_types: &b_uper,
            ioc: IocTables {
                sets: &sets_i64,
                keys_u16: &[],
                keys_i64: &bad_i64,
                types: &ioc_types,
                criticalities: &[],
                presences: &[],
                decl_ranks: &[],
            },
            ..IrTables::empty()
        };
        assert_eq!(
            IrValidator::validate(&t),
            Err(IrValidationError::IocKeysUnsorted {
                set_id: IocSetId::new(0),
                index: 1,
            })
        );

        // 8. Invalid wide range (lb > ub)
        let bad_wide = [WideRangeEntry { lb: 100, ub: 50 }];
        let t = IrTables {
            wide_ranges: &bad_wide,
            ..IrTables::empty()
        };
        assert_eq!(
            IrValidator::validate(&t),
            Err(IrValidationError::InvalidWideRangeBounds {
                wide_id: WideRangeId::new(0),
            })
        );

        // 9. ExtGroup preamble overflow
        let members = [MemberEntry {
            type_id: TypeId::new(0),
            default_or_ioc: NO_DEFAULT_OR_IOC,
            tag_canonical: 0,
            flags: MemberFlags::NONE,
            ext_group_idx: 0,
        }];
        let bad_group = [ExtGroupEntry {
            member_start: 0,
            member_count: 1,
            version: 0,
            preamble_bits: 2,
            flags: 0,
            _pad: 0,
        }];
        let t = IrTables {
            aper_types: &b_aper,
            uper_types: &b_uper,
            members: &members,
            ext_groups: &bad_group,
            ..IrTables::empty()
        };
        assert_eq!(
            IrValidator::validate(&t),
            Err(IrValidationError::ExtGroupPreambleOverflow {
                group_id: ExtGroupId::new(0),
                preamble_bits: 2,
                member_count: 1,
            })
        );

        // 10. Alphabet unsorted chars
        let bad_alpha = [AlphabetEntry {
            chars_start: 0,
            char_count: 2,
            aper_bits: 2,
            uper_bits: 1,
            compacted: 0,
            _pad: 0,
            max_code: 90,
        }];
        let bad_chars = [90u32, 65u32];
        let t = IrTables {
            alphabets: &bad_alpha,
            alphabet_chars: &bad_chars,
            ..IrTables::empty()
        };
        assert_eq!(
            IrValidator::validate(&t),
            Err(IrValidationError::AlphabetCharsUnsorted {
                alphabet_id: AlphabetId::new(0),
                index: 1,
            })
        );

        // 11. DebugMeta mid-UTF-8-char span boundary
        let bad_spans = [StrSpan { offset: 0, len: 1 }];
        let t = IrTables {
            debug: Some(DebugMeta {
                strings: "\u{00E9}", // 2-byte UTF-8 'é'
                str_spans: &bad_spans,
                ..DebugMeta::empty()
            }),
            ..IrTables::empty()
        };
        assert_eq!(
            IrValidator::validate(&t),
            Err(IrValidationError::InvalidDebugStrSpan {
                str_id: StrId::new(0),
            })
        );

        // 12. Invalid EmitMode discriminant (>= 2)
        let mut bad_emit_aper = b_aper;
        let mut bad_emit_uper = b_uper;
        bad_emit_aper[0].emit_mode = 2;
        bad_emit_uper[0].emit_mode = 2;
        let t = IrTables {
            aper_types: &bad_emit_aper,
            uper_types: &bad_emit_uper,
            ..IrTables::empty()
        };
        assert_eq!(
            IrValidator::validate(&t),
            Err(IrValidationError::InvalidMetadataDiscriminant {
                type_id: TypeId::new(0),
            })
        );

        // 13. Non-zero _reserved byte must be rejected
        let mut bad_res_aper = b_aper;
        let mut bad_res_uper = b_uper;
        bad_res_aper[0]._reserved = 1;
        let t = IrTables {
            aper_types: &bad_res_aper,
            uper_types: &bad_res_uper,
            ..IrTables::empty()
        };
        assert_eq!(
            IrValidator::validate(&t),
            Err(IrValidationError::InvalidMetadataDiscriminant {
                type_id: TypeId::new(0),
            })
        );
        bad_res_aper[0]._reserved = 0;
        bad_res_uper[0]._reserved = 1;
        let t = IrTables {
            aper_types: &bad_res_aper,
            uper_types: &bad_res_uper,
            ..IrTables::empty()
        };
        assert_eq!(
            IrValidator::validate(&t),
            Err(IrValidationError::InvalidMetadataDiscriminant {
                type_id: TypeId::new(0),
            })
        );
    }

    #[cfg(feature = "alloc")]
    #[test]
    fn owned_ir_tables_builds_valid_borrowed_view() {
        let mut owned = OwnedIrTables::new();
        owned.aper_types.push(AperTypeDesc::new_primitive(
            TypeKind::Integer,
            AperRegime::OneOctetAligned,
        ));
        owned.uper_types.push(UperTypeDesc::new_primitive(
            TypeKind::Integer,
            UperRegime::ConstrainedBitField,
        ));
        owned.aper_types[0].range_or_ub = 256;
        owned.aper_types[0].bit_width = 8;
        owned.uper_types[0].range_or_ub = 256;
        owned.uper_types[0].bit_width = 8;
        owned.root_types.push(TypeId::new(0));

        let mut meta = OwnedDebugMeta::default();
        let name_id = meta.push_str("ProcedureCode");
        let mod_id = meta.push_str("S1AP-CommonDataTypes");
        meta.type_names.push(name_id);
        meta.type_modules.push(mod_id);
        owned.debug = Some(meta);

        let view = owned.as_view();
        assert_eq!(IrValidator::validate(&view), Ok(()));
        assert_eq!(
            view.debug.unwrap().type_name(TypeId::new(0)),
            Some("ProcedureCode")
        );
        assert_eq!(
            view.debug.unwrap().type_module(TypeId::new(0)),
            Some("S1AP-CommonDataTypes")
        );
    }
}
