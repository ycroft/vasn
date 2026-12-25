//! Strongly typed `.rodata` Table VM schema image (`TableImage`) for Phase 3 (`lower/`).
//!
//! Contains zero Rust/C source strings: every field storage operation, struct/choice/IOC/flat-IE
//! layout descriptor, bit-window slot path, and index table is represented as typed data ready for
//! mechanical verification in [`crate::codegen::lower::verify`] and pure rendering in Phase 4.

use std::collections::BTreeMap;

use vasn_ir::TypeId;

use crate::codegen::ir_view::{IntScalar, TableBitWindowSlotSpec, TableIocKeyKind};
use crate::codegen::model::OptionalRepr;

/// Strongly typed runtime `FieldStorageKind` operation + associated payload indices.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum FieldStorageOp {
    /// Inline 1-bit `BOOLEAN`.
    Bool,
    /// Zero-bit `NULL` (`()`).
    Null,
    /// Inline zero-IR constrained integer (`u8|u16|u32|i8|i16|i32`).
    FastConstrainedInt {
        /// Rust/C scalar width & signedness.
        scalar: IntScalar,
        /// Inclusive lower bound (`i32` in APER, `i16`-range in UPER).
        lb: i32,
        /// Exact unsigned range `ub - lb + 1`.
        range: u32,
    },
    /// Inline zero-IR non-extensible `ENUMERATED` (`#[repr(u8/u16/u32)]`).
    FastRootEnum {
        /// Discriminant bit width (`8`, `16`, or `32`).
        repr_bits: u8,
        /// Root enumeration item count.
        root_count: u32,
    },
    /// Inline zero-IR extensible root-only `ENUMERATED` (`#[repr(C, u16)]`).
    FastExtEnum {
        /// Root enumeration item count (`UnknownExt(u32)` discriminant).
        root_count: u16,
    },
    /// Inline zero-IR fixed `BIT STRING (SIZE(k))` (`1..=64` bits).
    FastFixedBits {
        /// Storage bucket width (`8`, `16`, `32`, or `64`).
        width_bucket: u8,
        /// Exact wire bit count (`1..=64`).
        bits: u8,
    },
    /// Inline zero-IR non-extensible variable `BIT STRING (SIZE(lb..ub))` (`lb < ub <= 64`).
    FastSmallBits {
        /// Storage bucket width (`8`, `16`, `32`, or `64`).
        width_bucket: u8,
        /// Inclusive lower bound (`0..64`).
        lb: u8,
        /// Inclusive upper bound (`1..=64`).
        ub: u8,
    },
    /// Inline zero-IR fixed `OCTET STRING (SIZE(n))` (`[u8; n]`, `n <= 16`).
    InlineBytes {
        /// Byte count `n`.
        len: u8,
    },
    /// Rare integer requiring runtime `IR_{APER,UPER}_TYPES[rt_tid]` descriptor lookup.
    DirectIrInt {
        /// Rust/C integer scalar.
        scalar: IntScalar,
        /// Runtime descriptor index into `SCHEMA_IR.{aper,uper}_types`.
        rt_tid: TypeId,
    },
    /// `65..=128`-bit fixed `BIT STRING` (`u128`) requiring runtime descriptor lookup.
    DirectIrFixedBitsU128 {
        /// Exact bit count (`65..=128`).
        bits: u8,
        /// Runtime descriptor index into `SCHEMA_IR.{aper,uper}_types`.
        rt_tid: TypeId,
    },
    /// Variable `BIT STRING` (`BitSlice<'a>`) requiring runtime descriptor lookup.
    DirectIrBitSlice {
        /// Runtime descriptor index into `SCHEMA_IR.{aper,uper}_types`.
        rt_tid: TypeId,
    },
    /// Variable `OCTET STRING` (`&'a [u8]`) requiring runtime descriptor lookup.
    DirectIrOctetSlice {
        /// Runtime descriptor index into `SCHEMA_IR.{aper,uper}_types`.
        rt_tid: TypeId,
    },
    /// Character string (`&'a str`) requiring runtime descriptor lookup.
    DirectIrStrSlice {
        /// Runtime descriptor index into `SCHEMA_IR.{aper,uper}_types`.
        rt_tid: TypeId,
    },
    /// Unkeyed `OPEN TYPE` (`&'a [u8]`).
    OpenTypeSlice,
    /// Nested Table-mode `SEQUENCE`/`SET` (`TableImage::structs[struct_idx]`).
    NestedSeq {
        /// Index into `TableImage::structs`.
        struct_idx: u32,
    },
    /// Nested Table-mode `CHOICE` (`TableImage::choices[choice_idx]`).
    Choice {
        /// Index into `TableImage::choices`.
        choice_idx: u32,
    },
    /// Direct Table-mode `SEQUENCE OF` / `SET OF` (`TableImage::seq_of_tables[desc_idx]`).
    SeqOfTableStruct {
        /// Index into `TableImage::seq_of_tables`.
        desc_idx: u16,
    },
    /// UPER 6-ISA `BatchBool` / `BatchConstrainedInt` (`TableImage::batch_ints[desc_idx]`).
    BatchConstrainedInt {
        /// Index into `TableImage::batch_ints`.
        desc_idx: u16,
    },
    /// Pure `.rodata` fused mandatory `BitWindowRun` (`TableImage::bit_window_runs[run_idx]`).
    BitWindowRun {
        /// Index into `TableImage::bit_window_runs`.
        run_idx: u32,
    },
    /// Table-mode keyed `OpenType` (`TableImage::ioc_tables[ioc_idx]`).
    KeyedOpenType {
        /// Index into `TableImage::ioc_tables`.
        ioc_idx: u16,
    },
    /// APER flattened L2/L3 `ProtocolIE-Container` (`TableImage::flat_containers[container_idx]`).
    FlatIeContainer {
        /// Index into `TableImage::flat_containers`.
        container_idx: u32,
    },
    /// APER flattened L3 empty `{ ... }` `ProtocolExtensionContainer` (`RawExtContainer<'a>`).
    OptRawExtContainer,
    /// APER flattened L1 `CHOICE` with promoted `choice-Extensions` (`TableImage::flat_choice_exts[choice_idx]`).
    FlatChoiceWithExt {
        /// Index into `TableImage::flat_choice_exts`.
        choice_idx: u32,
    },
    /// APER flattened top-level PDU envelope (`TableImage::flat_pdu_envs[env_idx]`).
    FlatPduEnvelope {
        /// Index into `TableImage::flat_pdu_envs`.
        env_idx: u32,
    },
    /// Index-dispatched custom codec arm (`CustomOpTable::entries[cb_idx]`).
    Custom {
        /// Index into `CustomOpTable::entries`.
        cb_idx: u16,
    },
}

/// Optionality / compact wrapper representation of a lowered `FieldLayoutEntry`.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum FieldOptionalMode {
    /// Mandatory inline value `T`.
    Mandatory,
    /// Mandatory 8-byte arena reference `&'a T`.
    MandatoryArenaRef,
    /// Optional inline value `AsnOpt<T>`.
    Optional,
    /// Optional 8-byte arena reference `Option<&'a T>`.
    OptArenaRef,
    /// Optional 16-byte pointer-niche slice/string (`OptSlice<'a, T>` / `OptStr<'a>`).
    OptNicheSlice,
    /// Optional 16-byte pointer-niche bit slice (`OptBitSlice<'a>`).
    OptNicheBitSlice,
    /// Optional inline small bit string (`OptSmallBitString<T>`).
    OptSmallBits,
    /// Optional 1-byte single-variant unit enum (`OptUnitFlag<T>`).
    OptUnitFlag,
    /// Mandatory member inside an `[[ ... ]]` extension addition group (`AsnOpt<T>`).
    ExtGroupMandatory,
    /// Extension-group mandatory 8-byte `Option<&'a T>`.
    ExtGroupArenaRef,
    /// Extension-group mandatory 16-byte `OptSlice`/`OptStr`.
    ExtGroupNicheSlice,
    /// Extension-group mandatory 16-byte `OptBitSlice`.
    ExtGroupNicheBitSlice,
    /// Extension-group mandatory inline `OptSmallBitString<T>`.
    ExtGroupSmallBits,
    /// Extension-group mandatory 1-byte `OptUnitFlag<T>`.
    ExtGroupUnitFlag,
}

impl FieldOptionalMode {
    /// Maps a Phase 1 [`OptionalRepr`] and extension-group mandatory flag to [`FieldOptionalMode`].
    #[inline]
    pub const fn from_opt_repr(opt_repr: OptionalRepr, is_ext_group_mandatory: bool) -> Self {
        match (opt_repr, is_ext_group_mandatory) {
            (OptionalRepr::Mandatory, false) => Self::Mandatory,
            (OptionalRepr::MandatoryArenaRef, false) => Self::MandatoryArenaRef,
            (OptionalRepr::AsnOpt, false) => Self::Optional,
            (OptionalRepr::AsnOpt, true) => Self::ExtGroupMandatory,
            (OptionalRepr::ArenaRef, false) => Self::OptArenaRef,
            (OptionalRepr::ArenaRef, true) => Self::ExtGroupArenaRef,
            (OptionalRepr::OptSlice | OptionalRepr::OptStr, false) => Self::OptNicheSlice,
            (OptionalRepr::OptSlice | OptionalRepr::OptStr, true) => Self::ExtGroupNicheSlice,
            (OptionalRepr::OptBitSlice, false) => Self::OptNicheBitSlice,
            (OptionalRepr::OptBitSlice, true) => Self::ExtGroupNicheBitSlice,
            (OptionalRepr::OptSmallBits(_), false) => Self::OptSmallBits,
            (OptionalRepr::OptSmallBits(_), true) => Self::ExtGroupSmallBits,
            (OptionalRepr::OptUnitFlag, false) => Self::OptUnitFlag,
            (OptionalRepr::OptUnitFlag, true) => Self::ExtGroupUnitFlag,
            (OptionalRepr::Mandatory, true) => Self::ExtGroupMandatory,
            (OptionalRepr::MandatoryArenaRef, true) => Self::ExtGroupArenaRef,
        }
    }
}

/// Identifies the concrete Rust struct field or enum payload slot targeted by a [`LoweredFieldEntry`],
/// so Phase 4 can render `offset_of!`, `align_of!`, and `AsnOpt::<T>::VALUE_OFFSET` without
/// Phase 3 touching any target-language syntax.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum FieldTarget {
    /// Member `member_offset` of `struct_tid` (type `field_tid`, optional `boxed`).
    StructMember {
        /// Enclosing `SEQUENCE`/`SET` `TypeId`.
        struct_tid: TypeId,
        /// Member offset (`0..root_count + ext_count`).
        member_offset: usize,
        /// Original member `TypeId`.
        field_tid: TypeId,
        /// `true` if cycle-broken `&'a T`.
        boxed: bool,
    },
    /// Non-unit payload of `#[repr(C, u16)]` `CHOICE` `choice_tid`.
    ChoiceVariant {
        /// Enclosing `CHOICE` `TypeId`.
        choice_tid: TypeId,
        /// Original alternative `TypeId`.
        payload_tid: TypeId,
        /// `true` if cycle-broken `&'a T`.
        boxed: bool,
    },
    /// Non-unit payload of `#[repr(C, u16)]` `KeyedOpenType` `ot_tid`.
    IocVariant {
        /// Enclosing `KeyedOpenType` `TypeId`.
        ot_tid: TypeId,
        /// Original IOC entry target `TypeId`.
        target_tid: TypeId,
        /// `true` if cycle-broken `&'a T`.
        boxed: bool,
    },
    /// Element field descriptor for APER L1 `FlatSingleIeDesc` (offset 0).
    FlatSingleIeElem {
        /// Unwrapped inner element `TypeId`.
        inner_tid: TypeId,
    },
    /// Member `entry_idx` of APER L2/L3 `FlatIeContainer` `container_tid`.
    FlatContainerField {
        /// Enclosing flattened container `TypeId`.
        container_tid: TypeId,
        /// Declaration-order entry index (`0..entry_count`).
        entry_idx: usize,
        /// Entry value `TypeId`.
        target_tid: TypeId,
    },
    /// Non-unit payload of APER L1 `FlatChoiceExt` `choice_tid`.
    FlatChoiceVariant {
        /// Enclosing flattened choice `TypeId`.
        choice_tid: TypeId,
        /// Variant payload `TypeId`.
        target_tid: TypeId,
    },
    /// Non-unit payload of APER `FlatPduEnvelope` `env_tid`.
    FlatPduVariant {
        /// Enclosing PDU envelope `TypeId`.
        env_tid: TypeId,
        /// Procedure value `TypeId`.
        target_tid: TypeId,
    },
    /// Sentinel entry for `FieldStorageOp::BitWindowRun` (offset 0, align 1).
    BitWindowRunSentinel,
    /// Unit `()` payload variant (`ChoiceVariant` / `IocVariant` / `FlatChoiceVariant` / `FlatPduVariant`).
    NullVariant,
}

/// One lowered entry in `{APER,UPER}_FIELD_LAYOUTS`.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct LoweredFieldEntry {
    /// Target struct field or enum payload slot for offset/align rendering.
    pub target: FieldTarget,
    /// Storage opcode and resolved auxiliary index.
    pub op: FieldStorageOp,
    /// Optionality / arena-ref flag.
    pub optional_mode: FieldOptionalMode,
}

/// One lowered entry in `{APER,UPER}_STRUCT_LAYOUTS`.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct LoweredStructLayout {
    /// Original `SEQUENCE`/`SET` `TypeId`.
    pub tid: TypeId,
    /// APER runtime descriptor index in `SCHEMA_IR.aper_types` (`TypeId::INVALID` for UPER).
    pub runtime_tid: TypeId,
    /// Starting index in `TableImage::fields`.
    pub fields_start: u32,
    /// Number of emitted root `FieldLayoutEntry`s (after `BitWindowRun` collapsing).
    pub field_count: u32,
    /// Number of root `OPTIONAL`/`DEFAULT` preamble bits.
    pub preamble_bits: u16,
    /// `true` if `...` extension marker is present.
    pub extensible: bool,
    /// Index into `TableImage::struct_exts` if `ext_count > 0`, else `None` (`NO_EXT_DESC`).
    pub ext_desc_idx: Option<u32>,
}

/// One lowered entry in `{APER,UPER}_STRUCT_EXTS`.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct LoweredStructExt {
    /// Enclosing `SEQUENCE` struct [`TypeId`].
    pub struct_tid: TypeId,
    /// Starting index in `TableImage::ext_items`.
    pub items_start: u32,
    /// Number of extension items (standalone additions + extension addition groups).
    pub item_count: u16,
    /// Member offset of the first extension field in `#[repr(C)]` layout order when all
    /// extension fields form a contiguous zero-init-valid tail (`ext_tail_offset..struct_size`).
    pub first_ext_member: Option<usize>,
}

/// One lowered entry in `{APER,UPER}_EXT_ITEMS`.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct LoweredExtItem {
    /// Starting index in `TableImage::fields`.
    pub fields_start: u32,
    /// Number of fields in this item (`1` for standalone, `>= 1` for `[[ ... ]]` group).
    pub field_count: u16,
    /// Inner preamble bit count (`0` for standalone, group optional count for `[[ ... ]]`).
    pub preamble_bits: u8,
    /// `true` for `[[ ... ]]` extension addition groups (`ExtItemFlags::IS_GROUP`).
    pub is_group: bool,
}

/// One lowered entry in `{APER,UPER}_CHOICES`.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct LoweredChoiceLayout {
    /// Original `CHOICE` `TypeId`.
    pub tid: TypeId,
    /// Starting index in `TableImage::fields`.
    pub variants_start: u32,
    /// Root alternative count.
    pub root_count: u16,
    /// Extension alternative count.
    pub ext_count: u16,
    /// `true` if `...` extension marker is present.
    pub extensible: bool,
    /// `true` if `tid` participates in a runtime recursion cycle.
    pub is_recursive: bool,
}

/// One lowered entry in `{APER,UPER}_IOC_TABLES`.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct LoweredIocTable {
    /// Owning `SEQUENCE`/`SET` `TypeId`.
    pub parent_tid: TypeId,
    /// Sibling `@key` root member offset inside `parent_tid`.
    pub key_member_offset: usize,
    /// Target `KeyedOpenType` `TypeId`.
    pub ot_tid: TypeId,
    /// Runtime scalar key width & signedness (`IocKeyKind`).
    pub key_kind: TableIocKeyKind,
    /// Starting index in `ioc_keys_u16` (when `!keys_i64`) or `ioc_keys_i64` (when `keys_i64`).
    pub keys_start: u32,
    /// `true` if keys are stored in `ioc_keys_i64` (`IocTableFlags::KEYS_I64`).
    pub keys_i64: bool,
    /// Starting index in `TableImage::fields`.
    pub variants_start: u32,
    /// Number of known IOC entries.
    pub entry_count: u16,
}

/// One lowered entry in `{APER,UPER}_BIT_WINDOW_SLOTS`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoweredBitWindowSlot {
    /// Outer enclosing Table-mode `SEQUENCE`/`SET` `TypeId`.
    pub outer_tid: TypeId,
    /// Field path hops `(struct_tid, member_offset)` from `outer_tid` to the leaf scalar (`1..=4`).
    pub path: Vec<(TypeId, usize)>,
    /// Right-shift from LSB of the enclosing big-endian bit window (`0..64`).
    pub bit_shift: u32,
    /// Slot wire/storage specification.
    pub spec: TableBitWindowSlotSpec,
}

/// One lowered entry in `{APER,UPER}_BIT_WINDOW_RUNS`.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct LoweredBitWindowRun {
    /// Starting index in `TableImage::bit_window_slots`.
    pub slots_start: u32,
    /// Number of leaf slots in this run.
    pub slot_count: u16,
    /// Total encoded bit width (`2..=64`).
    pub total_bits: u8,
}

/// One lowered entry in `{APER,UPER}_SEQ_OF_TABLES`.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct LoweredSeqOfTable {
    /// Target element index (`structs`, `choices`, or `flat_single_ies` depending on `flags`).
    pub elem_struct_idx: u16,
    /// Bitflags (`EXTENSIBLE=1<<0`, `ELEM_RECURSIVE=1<<1`, `IS_CHOICE=1<<2`, `SINGLE_IE=1<<3`).
    pub flags: u8,
    /// `SIZE` lower bound.
    pub lb: u32,
    /// `SIZE` upper bound (`u32::MAX` if unbounded).
    pub ub: u32,
}

/// One lowered entry in `UPER_BATCH_INTS` (covers both `BatchConstrainedInt` and `BatchBool`).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct LoweredBatchInt {
    /// Inclusive element lower bound (`0` for `BatchBool`).
    pub lb: i32,
    /// Inclusive element upper bound (`1` for `BatchBool`).
    pub ub: i32,
    /// `SIZE` lower bound.
    pub size_lb: u32,
    /// `SIZE` upper bound (`u32::MAX` if unbounded).
    pub size_ub: u32,
    /// Wire bit width per element (`1..=16`).
    pub elem_bits: u8,
    /// Runtime `BatchIntElemKind` discriminant (`0=U8, 1=U16, 2=I8, 3=I16, 4=Bool`).
    pub elem_kind: u8,
    /// `true` if `SIZE` constraint is extensible (`BatchIntFlags::SIZE_EXTENSIBLE`).
    pub size_extensible: bool,
}

/// One lowered entry in `APER_FLAT_IE_ITEMS`.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct LoweredFlatIeItem {
    /// 3GPP IE / Extension ID (`0..=65535`) or ProcedureCode (`0..=255`).
    pub id: u16,
    /// Canonical criticality (`0=reject, 1=ignore, 2=notify`).
    pub criticality: u8,
    /// `true` iff `PRESENCE mandatory`.
    pub is_mandatory: bool,
}

/// One lowered entry in `APER_FLAT_SINGLE_IES`.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct LoweredFlatSingleIe {
    /// Original `FlatSingleIeList` `TypeId`.
    pub tid: TypeId,
    /// Unwrapped inner element `TypeId`.
    pub inner_tid: TypeId,
    /// Index of the element's `FieldLayoutEntry` in `TableImage::fields`.
    pub field_idx: u32,
    /// Expected 3GPP IE ID.
    pub ie_id: u16,
    /// Expected criticality.
    pub criticality: u8,
    /// `true` for 8-bit key (`FlatSingleIeFlags::KEY_U8`).
    pub key_u8: bool,
}

/// One lowered entry in `APER_FLAT_CONTAINERS`.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct LoweredFlatContainer {
    /// Original flattened container `TypeId`.
    pub tid: TypeId,
    /// Bitmask of mandatory entries (bit `i` == entry `i` is mandatory).
    pub mandatory_mask: u64,
    /// Starting index in `TableImage::fields`.
    pub fields_start: u32,
    /// Starting index in `TableImage::flat_ie_items`.
    pub items_start: u32,
    /// Starting index in `TableImage::ioc_keys_u16` (valid when `has_sorted_index`).
    pub sorted_keys_start: u32,
    /// Starting index in `TableImage::flat_sorted_remap` (valid when `has_sorted_index`).
    pub remap_start: u32,
    /// Number of known IE entries.
    pub entry_count: u8,
    /// `true` if outer wrapper `SEQUENCE` carries an extension bit.
    pub has_outer_seq_ext: bool,
    /// `true` if trailing `unknown_ies: &'a [RawProtocolIe<'a>]` is present.
    pub extensible: bool,
    /// `true` for L3 `ProtocolExtensionContainer`, `false` for L2 `ProtocolIE-Container`.
    pub is_ext_container: bool,
    /// `true` if `entry_count > 8` (uses sorted binary/SIMD key index + remap table).
    pub has_sorted_index: bool,
}

/// One lowered entry in `APER_FLAT_CHOICES`.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct LoweredFlatChoiceExt {
    /// Original flattened `CHOICE` `TypeId`.
    pub tid: TypeId,
    /// Starting index in `TableImage::fields`.
    pub variants_start: u32,
    /// Starting index in `TableImage::flat_ie_items`.
    pub ext_items_start: u32,
    /// Wire root alternative count (including `choice-Extensions`).
    pub wire_root_count: u16,
    /// Wire index of the `choice-Extensions` arm.
    pub ext_alt_idx: u16,
    /// Number of promoted known extension entries.
    pub ext_ie_count: u16,
    /// `true` if `tid` participates in a runtime recursion cycle.
    pub is_recursive: bool,
}

/// One lowered entry in `APER_FLAT_PDU_ENVELOPES`.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct LoweredFlatPduEnv {
    /// Original flattened PDU envelope `TypeId`.
    pub tid: TypeId,
    /// Starting index in `TableImage::fields`.
    pub variants_start: u32,
    /// Starting index in `TableImage::flat_ie_items`.
    pub items_start: u32,
    /// Starting index in `TableImage::ioc_keys_u16` (valid when `has_sorted_keys`).
    pub keys_start: u32,
    /// Number of known procedure entries.
    pub entry_count: u16,
    /// `true` for 16-bit key (`FlatPduEnvelopeFlags::KEY_U16`), `false` for 8-bit `ProcedureCode`.
    pub key_u16: bool,
    /// `true` if `entry_count > 8` (`FlatPduEnvelopeFlags::HAS_SORTED_KEYS`).
    pub has_sorted_keys: bool,
}

/// Complete strongly typed `.rodata` Table VM image produced by Phase 3 (`lower/`).
#[derive(Clone, Debug, Default)]
pub struct TableImage {
    /// `SEQUENCE`/`SET` `TypeId` -> index into [`Self::structs`].
    pub struct_indices: BTreeMap<TypeId, u32>,
    /// `CHOICE` `TypeId` -> index into [`Self::choices`].
    pub choice_indices: BTreeMap<TypeId, u32>,
    /// APER `FlatIeContainer` `TypeId` -> index into [`Self::flat_containers`].
    pub flat_container_indices: BTreeMap<TypeId, u32>,
    /// APER `FlatSingleIeList` `TypeId` -> index into [`Self::flat_single_ies`].
    pub flat_single_ie_indices: BTreeMap<TypeId, u16>,
    /// APER `FlatChoiceExt` `TypeId` -> index into [`Self::flat_choice_exts`].
    pub flat_choice_ext_indices: BTreeMap<TypeId, u32>,
    /// APER `FlatPduEnvelope` `TypeId` -> index into [`Self::flat_pdu_envs`].
    pub flat_pdu_env_indices: BTreeMap<TypeId, u32>,

    /// Contiguous field / variant layout descriptors (`{APER,UPER}_FIELD_LAYOUTS`).
    pub fields: Vec<LoweredFieldEntry>,
    /// Table-mode struct descriptors (`{APER,UPER}_STRUCT_LAYOUTS`).
    pub structs: Vec<LoweredStructLayout>,
    /// Known-extension struct descriptors (`{APER,UPER}_STRUCT_EXTS`).
    pub struct_exts: Vec<LoweredStructExt>,
    /// Extension addition item descriptors (`{APER,UPER}_EXT_ITEMS`).
    pub ext_items: Vec<LoweredExtItem>,
    /// Table-mode `CHOICE` descriptors (`{APER,UPER}_CHOICES`).
    pub choices: Vec<LoweredChoiceLayout>,
    /// Table-mode keyed `OpenType` IOC descriptors (`{APER,UPER}_IOC_TABLES`).
    pub ioc_tables: Vec<LoweredIocTable>,
    /// Shared `u16` sorted key pool (`{APER,UPER}_IOC_KEYS_U16`).
    pub ioc_keys_u16: Vec<u16>,
    /// Shared `i64` sorted key pool (`{APER,UPER}_IOC_KEYS_I64`).
    pub ioc_keys_i64: Vec<i64>,
    /// Fused mandatory Table bit-window run descriptors (`{APER,UPER}_BIT_WINDOW_RUNS`).
    pub bit_window_runs: Vec<LoweredBitWindowRun>,
    /// Fused mandatory Table bit-window leaf slot descriptors (`{APER,UPER}_BIT_WINDOW_SLOTS`).
    pub bit_window_slots: Vec<LoweredBitWindowSlot>,
    /// Deduplicated `SeqOfTableDesc` entries (`{APER,UPER}_SEQ_OF_TABLES`).
    pub seq_of_tables: Vec<LoweredSeqOfTable>,
    /// Deduplicated UPER `BatchIntDesc` entries (`UPER_BATCH_INTS`).
    pub batch_ints: Vec<LoweredBatchInt>,

    /// APER L1 flattened single-IE list descriptors (`APER_FLAT_SINGLE_IES`).
    pub flat_single_ies: Vec<LoweredFlatSingleIe>,
    /// APER L2/L3 flattened container descriptors (`APER_FLAT_CONTAINERS`).
    pub flat_containers: Vec<LoweredFlatContainer>,
    /// APER flattened IE metadata pool (`APER_FLAT_IE_ITEMS`).
    pub flat_ie_items: Vec<LoweredFlatIeItem>,
    /// APER sorted-key-to-declaration-order remap pool (`APER_FLAT_SORTED_REMAP`).
    pub flat_sorted_remap: Vec<u8>,
    /// APER L1 flattened `CHOICE` descriptors (`APER_FLAT_CHOICES`).
    pub flat_choice_exts: Vec<LoweredFlatChoiceExt>,
    /// APER flattened PDU envelope descriptors (`APER_FLAT_PDU_ENVELOPES`).
    pub flat_pdu_envs: Vec<LoweredFlatPduEnv>,
}

impl TableImage {
    /// Returns `true` if no Table VM or Flat-IE tables were registered.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.structs.is_empty()
            && self.choices.is_empty()
            && self.flat_containers.is_empty()
            && self.flat_single_ies.is_empty()
            && self.flat_choice_exts.is_empty()
            && self.flat_pdu_envs.is_empty()
    }

    /// Returns `true` if any APER Flat-IE table pool is non-empty.
    #[inline]
    pub fn has_flat_tables(&self) -> bool {
        !self.flat_containers.is_empty()
            || !self.flat_ie_items.is_empty()
            || !self.flat_sorted_remap.is_empty()
            || !self.flat_single_ies.is_empty()
            || !self.flat_choice_exts.is_empty()
            || !self.flat_pdu_envs.is_empty()
    }
}
