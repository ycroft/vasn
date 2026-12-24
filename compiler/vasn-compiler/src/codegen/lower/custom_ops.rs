//! Strongly typed index-dispatched `Custom` Table VM codec table (`CustomOpTable`) with
//! target-independent semantic deduplication (zero Rust/C source strings).

use std::collections::{BTreeMap, BTreeSet};

use vasn_ir::{AlphabetId, AperRegime, NO_PAYLOAD, TypeId, TypeKind, UperRegime, WideRangeId};

use crate::codegen::decide::{BatchBoolPlan, BatchIntPlan, CodecDecisions, SeqOfDecision};
use crate::codegen::ir_view::{IntScalar, RuleIrView};
use crate::codegen::lower::runtime_ir::RuntimeIrBuilder;
use crate::codegen::lower::table_image::TableImage;
use crate::codegen::model::{DataModel, EdgeStorage, LogicalType};
use crate::codegen::profile::CodegenRule;

/// Target-independent canonical value type identity (in 1-to-1 bijection with Rust ABI types).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum CanonicalTypeKey {
    /// `bool`
    Bool,
    /// `()`
    Unit,
    /// Primitive integer or inline `BIT STRING` scalar (`u8..u128`, `i8..i128`).
    Scalar(u8),
    /// `BitSlice<'a>`
    BitSlice,
    /// `[u8; N]`
    InlineBytes(usize),
    /// `&'a [u8]`
    ByteSlice,
    /// `&'a str`
    StrSlice,
    /// Nominal `struct` / `enum` / `FlatEmptyExt` type (unique per concrete `TypeId`).
    Nominal(TypeId),
    /// `&'a [Elem]`
    Slice(Box<CanonicalTypeKey>),
    /// `FixedVec<Elem, CAP>`
    FixedVec(Box<CanonicalTypeKey>, u16),
    /// `&'a Inner` (boxed edge)
    Ref(Box<CanonicalTypeKey>),
}

/// Canonical `SEQUENCE OF`/`SET OF` length-determinant decode specification.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum SeqOfLenDecodeSpec {
    /// Fixed size `lb == ub < 65536`.
    Fixed {
        /// Exact count.
        count: u32,
        /// `true` if `SIZE` is extensible.
        ext: bool,
    },
    /// Constrained size `lb < ub < 65536`.
    Constrained {
        /// Lower bound.
        lb: u32,
        /// Upper bound (`< 65536`).
        ub: u32,
        /// `true` if `SIZE` is extensible.
        ext: bool,
    },
    /// Unconstrained or `ub >= 65536` (`lb` not used during decode).
    Unconstrained {
        /// `true` if `SIZE` is extensible.
        ext: bool,
    },
}

impl SeqOfLenDecodeSpec {
    /// Constructs a canonical decode length spec from `(lb, ub, ext)`.
    #[inline]
    pub const fn from_bounds(lb: u32, ub: Option<u32>, ext: bool) -> Self {
        match ub {
            Some(u) if u < 65536 => {
                if lb == u {
                    Self::Fixed { count: u, ext }
                } else {
                    Self::Constrained { lb, ub: u, ext }
                }
            }
            _ => Self::Unconstrained { ext },
        }
    }
}

/// Canonical `SEQUENCE OF`/`SET OF` length-determinant encode specification.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum SeqOfLenEncodeSpec {
    Constrained { lb: u32, ub: u32, ext: bool },
    UnconstrainedExt,
    Unconstrained { lb: u32 },
}

impl SeqOfLenEncodeSpec {
    #[inline]
    const fn from_bounds(lb: u32, ub: Option<u32>, ext: bool) -> Self {
        match ub {
            Some(u) if u < 65536 => Self::Constrained { lb, ub: u, ext },
            _ if ext => Self::UnconstrainedExt,
            _ => Self::Unconstrained { lb },
        }
    }
}

/// Structured decode operation for one `__*tbl_custom_decode` match arm.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CustomDecodeOp {
    /// Boxed Table-mode `SEQUENCE`/`SET` (`__*_tbl_decode_boxed_table_raw`).
    BoxedTableStruct {
        /// Index into `TableImage::structs`.
        struct_idx: u32,
        /// `true` if `inner_tid` participates in a recursion cycle.
        recursive: bool,
        /// Inner unboxed `TypeId` (preserving aliases for type expr).
        inner_tid: TypeId,
    },
    /// Boxed Table-mode `CHOICE` (`__*_tbl_decode_boxed_choice_raw`).
    BoxedTableChoice {
        /// Index into `TableImage::choices`.
        choice_idx: u32,
        /// Inner unboxed `TypeId`.
        inner_tid: TypeId,
    },
    /// Boxed custom inner type (`__*_tbl_decode_boxed_custom_raw`).
    BoxedCustom {
        /// Recursive index into `CustomOpTable::entries`.
        inner_cb_idx: u16,
        /// Inner unboxed `TypeId`.
        inner_tid: TypeId,
    },
    /// APER flattened L2/L3 `FlatIeContainer`.
    FlatIeContainer {
        /// Index into `TableImage::flat_containers`.
        container_idx: u32,
        /// Concrete container `TypeId`.
        tid: TypeId,
    },
    /// APER flattened L1 `FlatChoiceExt`.
    FlatChoiceExt {
        /// Index into `TableImage::flat_choice_exts`.
        choice_idx: u32,
        /// Concrete choice `TypeId`.
        tid: TypeId,
    },
    /// APER flattened `FlatPduEnvelope`.
    FlatPduEnvelope {
        /// Index into `TableImage::flat_pdu_envs`.
        env_idx: u32,
        /// Concrete envelope `TypeId`.
        tid: TypeId,
    },
    /// Direct Table-mode `SEQUENCE`/`SET` (`decode_struct_into_trusted`).
    TableStruct {
        /// Index into `TableImage::structs`.
        struct_idx: u32,
        /// `true` if `tid` participates in a recursion cycle.
        recursive: bool,
        /// Concrete struct `TypeId`.
        tid: TypeId,
    },
    /// Direct Table-mode `CHOICE` (`decode_choice_into_trusted`).
    TableChoice {
        /// Index into `TableImage::choices`.
        choice_idx: u32,
        /// Concrete choice `TypeId`.
        tid: TypeId,
    },
    /// Direct non-table (Unrolled or ColdGen) nominal `SEQUENCE`/`SET`/`CHOICE` (`T::__decode_into`).
    UnrolledNominal {
        /// Concrete nominal `TypeId`.
        tid: TypeId,
    },
    /// UPER 6-ISA `BatchBool` inside a custom decode arm.
    SeqOfBatchBool {
        /// Concrete `SeqOf` `TypeId`.
        seq_of_tid: TypeId,
        /// Element `TypeId`.
        elem_tid: TypeId,
        /// Activated `BatchBoolPlan`.
        plan: BatchBoolPlan,
    },
    /// UPER 6-ISA `BatchConstrainedInt` inside a custom decode arm.
    SeqOfBatchInt {
        /// Concrete `SeqOf` `TypeId`.
        seq_of_tid: TypeId,
        /// Activated `BatchIntPlan`.
        plan: BatchIntPlan,
    },
    /// Outlined `#[inline(never)]` decode helper (`FixedVec` in APER/UPER, `BatchStruct` in UPER).
    OutlinedHelper {
        /// Monotonic index into `CustomOpTable::outlined_helpers`.
        helper_id: usize,
        /// Concrete `SeqOf` `TypeId`.
        seq_of_tid: TypeId,
    },
    /// Pool `SEQUENCE OF`/`SET OF` of Table-mode `SEQUENCE`/`SET` (`__*_tbl_decode_table_slice_raw`).
    SeqOfTableStructSlice {
        /// Concrete `SeqOf` `TypeId`.
        seq_of_tid: TypeId,
        /// Element `TypeId`.
        elem_tid: TypeId,
        /// Index into `TableImage::structs`.
        struct_idx: u32,
        /// `true` if element participates in a recursion cycle.
        recursive: bool,
    },
    /// Pool `SEQUENCE OF`/`SET OF` of Table-mode `CHOICE` (`__*_tbl_decode_choice_slice_raw`).
    SeqOfTableChoiceSlice {
        /// Concrete `SeqOf` `TypeId`.
        seq_of_tid: TypeId,
        /// Element `TypeId`.
        elem_tid: TypeId,
        /// Index into `TableImage::choices`.
        choice_idx: u32,
    },
    /// Pool `SEQUENCE OF`/`SET OF` of unrolled/coldgen `SEQUENCE`/`SET`/`CHOICE` (`__vasn_decode_slice_into` calling `Elem::__decode_into` directly).
    SeqOfUnrolledNominalSlice {
        /// Concrete `SeqOf` `TypeId`.
        seq_of_tid: TypeId,
        /// Element `TypeId`.
        elem_tid: TypeId,
        /// Resolved concrete nominal element `TypeId`.
        elem_concrete: TypeId,
    },
    /// Pool `SEQUENCE OF`/`SET OF` of custom element (`__*_tbl_decode_custom_slice_raw`).
    SeqOfCustomSlice {
        /// Concrete `SeqOf` `TypeId`.
        seq_of_tid: TypeId,
        /// Element `TypeId`.
        elem_tid: TypeId,
        /// `true` if element is boxed.
        elem_boxed: bool,
        /// Recursive index into `CustomOpTable::entries`.
        elem_cb_idx: u16,
    },
    /// Small scalar/slice leaf (`Null`, extensible `Enumerated`, `OID`, `Real`, etc.).
    LeafValue {
        /// Concrete leaf `TypeId`.
        tid: TypeId,
    },
}

/// Outlined `#[inline(never)]` helper function metadata (`__aper_tbl_dec_fv_{id}` / `__uper_tbl_dec_out_{id}`).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct OutlinedDecodeHelper {
    /// Monotonic helper index (`0, 1, 2, ...`).
    pub helper_id: usize,
    /// Concrete `SeqOf` `TypeId` decoded in place into `dst`.
    pub seq_of_tid: TypeId,
}

/// One entry in `{APER,UPER}_CUSTOM_META` and `__*_tbl_custom_{decode,encode}`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CustomOpEntry {
    /// Original field `TypeId` used for Rust type rendering (`field_ty_a`/`'_`/`'static`).
    pub field_tid: TypeId,
    /// `true` if the field is boxed (`&'a T`).
    pub boxed: bool,
    /// Structured decode operation for `__*_tbl_custom_decode`.
    pub decode_op: CustomDecodeOp,
    /// Present when this entry has an encode arm in `__*_tbl_custom_encode` (`(encode_tid, encode_boxed)`).
    pub encode_target: Option<(TypeId, bool)>,
}

/// Complete lowered index-dispatched custom codec table produced by Phase 3 (`lower/`).
#[derive(Clone, Debug, Default)]
pub struct CustomOpTable {
    /// Ordered custom codec entries (indices match `FieldStorageOp::Custom { cb_idx }`).
    pub entries: Vec<CustomOpEntry>,
    /// Outlined `#[inline(never)]` decode helpers emitted immediately before `__*_tbl_custom_decode`.
    pub outlined_helpers: Vec<OutlinedDecodeHelper>,
    /// Emits `__*_tbl_decode_table_slice_raw`.
    pub uses_table_slice_helper: bool,
    /// Emits `__*_tbl_decode_choice_slice_raw`.
    pub uses_choice_slice_helper: bool,
    /// Emits `__*_tbl_decode_custom_slice_raw`.
    pub uses_custom_slice_helper: bool,
    /// Emits `__*_tbl_decode_boxed_table_raw`.
    pub uses_boxed_table_helper: bool,
    /// Emits `__*_tbl_decode_boxed_choice_raw`.
    pub uses_boxed_choice_helper: bool,
    /// Emits `__*_tbl_decode_boxed_custom_raw`.
    pub uses_boxed_custom_helper: bool,
    /// Nominal codec `TypeId`s directly invoked by custom arms (merged into Phase 3 dep closure).
    pub custom_codec_deps: BTreeSet<TypeId>,
}

/// Semantic wire-format key for leaf primitives (used strictly for exact dedup equivalence).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum LeafWireKey {
    Bool,
    Null,
    IntAper {
        ext: bool,
        regime: u8,
        wide: Option<(i128, i128)>,
        lb: i64,
        range: u32,
        scalar: u8,
    },
    IntUper {
        ext: bool,
        regime: u8,
        wide: Option<(i128, i128)>,
        lb: i64,
        range: u32,
        scalar: u8,
    },
    Nominal(TypeId),
    BitStringInline(u32),
    BitStringSlice {
        lb: u32,
        ub: Option<u32>,
        ext: bool,
    },
    OctetStringInline(usize),
    ByteSlice {
        lb: u32,
        ub: Option<u32>,
        ext: bool,
    },
    Utf8String,
    KnownMultiplierStr {
        kind: u8,
        lb: u32,
        ub: Option<u32>,
        ext: bool,
        alphabet: Option<u32>,
    },
    UnkeyedOpenType,
    FlatEmptyExt,
    FlatSingleIeList {
        ie_id: u16,
        criticality: u8,
        key_u8: bool,
        len_dec: SeqOfLenDecodeSpec,
        inner_ty: CanonicalTypeKey,
    },
}

/// Semantic decode-arm dedup key (isomorphic to `(field_ty_a, dec_arm)`).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum CustomDecodeKey {
    BoxedTableStruct {
        struct_idx: u32,
        recursive: bool,
    },
    BoxedTableChoice {
        choice_idx: u32,
    },
    BoxedCustom {
        inner_cb_idx: u16,
    },
    FlatIeContainer {
        container_idx: u32,
    },
    FlatChoiceExt {
        choice_idx: u32,
    },
    FlatPduEnvelope {
        env_idx: u32,
    },
    TableStruct {
        struct_idx: u32,
        recursive: bool,
    },
    TableChoice {
        choice_idx: u32,
    },
    UnrolledNominal {
        tid: TypeId,
    },
    SeqOfBatchBool {
        direct_bool: bool,
        len_spec: SeqOfLenDecodeSpec,
    },
    SeqOfBatchInt {
        scalar: u8,
        lb: i32,
        ub: i32,
        len_spec: SeqOfLenDecodeSpec,
    },
    OutlinedHelper {
        helper_id: usize,
    },
    SeqOfTableStructSlice {
        struct_idx: u32,
        recursive: bool,
        len_spec: SeqOfLenDecodeSpec,
    },
    SeqOfTableChoiceSlice {
        choice_idx: u32,
        len_spec: SeqOfLenDecodeSpec,
    },
    SeqOfUnrolledNominalSlice {
        elem_concrete: TypeId,
        len_spec: SeqOfLenDecodeSpec,
    },
    SeqOfCustomSlice {
        elem_cb_idx: u16,
        len_spec: SeqOfLenDecodeSpec,
    },
    Leaf(LeafWireKey),
}

/// Semantic encode-statement dedup key (isomorphic to `enc_stmt`).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum CustomEncodeKey {
    Boxed(Box<CustomEncodeKey>),
    Nominal,
    FlatEmptyExt,
    FlatSingleIeList {
        ie_id: u16,
        criticality: u8,
        key_u8: bool,
        pred_id: u32,
        len_enc: SeqOfLenEncodeSpec,
        inner: Box<CustomEncodeKey>,
    },
    SeqOf {
        is_static_cap: bool,
        len_enc: SeqOfLenEncodeSpec,
        elem_kind: SeqOfElemEncodeKey,
    },
    Leaf(LeafWireKey),
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum SeqOfElemEncodeKey {
    BatchBool {
        direct_bool: bool,
        elem_ty: CanonicalTypeKey,
    },
    BatchInt {
        scalar: u8,
        lb: i32,
        ub: i32,
    },
    BatchStruct {
        elem_tid: TypeId,
        stride_bits: u32,
    },
    Loop(Box<CustomEncodeKey>),
}

/// Borrowed read-only Phase 1–3 context passed into [`CustomOpBuilder`] registration methods.
#[derive(Copy, Clone)]
pub(crate) struct CustomOpCtx<'a> {
    pub(crate) model: &'a DataModel,
    pub(crate) ir: &'a RuleIrView<'a>,
    pub(crate) decisions: &'a CodecDecisions,
    pub(crate) image: &'a TableImage,
    pub(crate) rt_ir: &'a RuntimeIrBuilder,
}

/// Incremental builder for [`CustomOpTable`] used during Phase 3 lowering.
pub(crate) struct CustomOpBuilder {
    table: CustomOpTable,
    full_dedup: BTreeMap<(CanonicalTypeKey, CustomDecodeKey, CustomEncodeKey), u16>,
    decode_dedup: BTreeMap<(CanonicalTypeKey, CustomDecodeKey), u16>,
}

impl CustomOpBuilder {
    pub(crate) fn new() -> Self {
        Self {
            table: CustomOpTable::default(),
            full_dedup: BTreeMap::new(),
            decode_dedup: BTreeMap::new(),
        }
    }

    /// Registers a decode-only custom entry (for `BoxedCustom` or `SeqOfCustomSlice` elements),
    /// reusing any existing entry with the same `(CanonicalTypeKey, CustomDecodeKey)`.
    pub(crate) fn register_decode_only(
        &mut self,
        ctx: &CustomOpCtx<'_>,
        field_tid: TypeId,
        boxed: bool,
    ) -> u16 {
        mark_internal_codec_dep(ctx.model, ctx.ir, &mut self.table.custom_codec_deps, field_tid);
        let ty_key = canonical_type_key(ctx.model, ctx.ir, field_tid, boxed);
        let (decode_op, dec_key) = self.build_decode_op(ctx, field_tid, boxed);
        let dkey = (ty_key, dec_key);
        if let Some(&existing) = self.decode_dedup.get(&dkey) {
            return existing;
        }
        let idx = u16::try_from(self.table.entries.len())
            .expect("Table custom codec index overflowed u16");
        self.table.entries.push(CustomOpEntry {
            field_tid,
            boxed,
            decode_op,
            encode_target: None,
        });
        self.decode_dedup.insert(dkey, idx);
        idx
    }

    /// Registers a deduplicated decode + encode custom entry (upgrading a matching decode-only
    /// entry in place when available).
    pub(crate) fn register_full(
        &mut self,
        ctx: &CustomOpCtx<'_>,
        field_tid: TypeId,
        boxed: bool,
    ) -> u16 {
        mark_internal_codec_dep(ctx.model, ctx.ir, &mut self.table.custom_codec_deps, field_tid);
        let ty_key = canonical_type_key(ctx.model, ctx.ir, field_tid, boxed);
        let (decode_op, dec_key) = self.build_decode_op(ctx, field_tid, boxed);
        let enc_key = build_encode_key(ctx.model, ctx.ir, ctx.decisions, ctx.rt_ir, field_tid, boxed);

        let full_key = (ty_key.clone(), dec_key.clone(), enc_key);
        if let Some(&existing) = self.full_dedup.get(&full_key) {
            return existing;
        }
        let dkey = (ty_key, dec_key);
        if let Some(&existing) = self.decode_dedup.get(&dkey) {
            if self.table.entries[existing as usize].encode_target.is_none() {
                self.table.entries[existing as usize].encode_target = Some((field_tid, boxed));
                self.full_dedup.insert(full_key, existing);
                return existing;
            }
        }
        let idx = u16::try_from(self.table.entries.len())
            .expect("Table custom codec index overflowed u16");
        self.table.entries.push(CustomOpEntry {
            field_tid,
            boxed,
            decode_op,
            encode_target: Some((field_tid, boxed)),
        });
        self.decode_dedup.entry(dkey).or_insert(idx);
        self.full_dedup.insert(full_key, idx);
        idx
    }

    fn build_decode_op(
        &mut self,
        ctx: &CustomOpCtx<'_>,
        field_tid: TypeId,
        boxed: bool,
    ) -> (CustomDecodeOp, CustomDecodeKey) {
        let CustomOpCtx {
            model,
            ir,
            decisions,
            image,
            rt_ir,
        } = *ctx;
        let concrete = ir.resolve_alias(field_tid);

        // 1. Boxed field (`&'a Inner`): arena-allocate and decode in place.
        if boxed {
            if let Some(&sidx) = image.struct_indices.get(&concrete) {
                self.table.uses_boxed_table_helper = true;
                let rec = model.is_recursive(concrete);
                return (
                    CustomDecodeOp::BoxedTableStruct {
                        struct_idx: sidx,
                        recursive: rec,
                        inner_tid: field_tid,
                    },
                    CustomDecodeKey::BoxedTableStruct {
                        struct_idx: sidx,
                        recursive: rec,
                    },
                );
            }
            if let Some(&cidx) = image.choice_indices.get(&concrete) {
                self.table.uses_boxed_choice_helper = true;
                return (
                    CustomDecodeOp::BoxedTableChoice {
                        choice_idx: cidx,
                        inner_tid: field_tid,
                    },
                    CustomDecodeKey::BoxedTableChoice { choice_idx: cidx },
                );
            }
            let inner_cb_idx = self.register_decode_only(ctx, field_tid, false);
            self.table.uses_boxed_custom_helper = true;
            return (
                CustomDecodeOp::BoxedCustom {
                    inner_cb_idx,
                    inner_tid: field_tid,
                },
                CustomDecodeKey::BoxedCustom { inner_cb_idx },
            );
        }

        // 2. APER flattened nominal shapes.
        if let Some(&cidx) = image.flat_container_indices.get(&concrete) {
            return (
                CustomDecodeOp::FlatIeContainer {
                    container_idx: cidx,
                    tid: concrete,
                },
                CustomDecodeKey::FlatIeContainer {
                    container_idx: cidx,
                },
            );
        }
        if let Some(&cidx) = image.flat_choice_ext_indices.get(&concrete) {
            return (
                CustomDecodeOp::FlatChoiceExt {
                    choice_idx: cidx,
                    tid: concrete,
                },
                CustomDecodeKey::FlatChoiceExt { choice_idx: cidx },
            );
        }
        if let Some(&eidx) = image.flat_pdu_env_indices.get(&concrete) {
            return (
                CustomDecodeOp::FlatPduEnvelope {
                    env_idx: eidx,
                    tid: concrete,
                },
                CustomDecodeKey::FlatPduEnvelope { env_idx: eidx },
            );
        }

        // 3. Direct composite types (`FlatIeContainer`/`FlatPduEnvelope` unrolled, `Struct`, `Choice`, `SeqOf`).
        match model.logical_type(concrete) {
            Some(LogicalType::FlatIeContainer(_) | LogicalType::FlatPduEnvelope(_)) => {
                return (
                    CustomDecodeOp::UnrolledNominal { tid: concrete },
                    CustomDecodeKey::UnrolledNominal { tid: concrete },
                );
            }
            Some(LogicalType::Struct(_)) => {
                if let Some(&sidx) = image.struct_indices.get(&concrete) {
                    let rec = model.is_recursive(concrete);
                    return (
                        CustomDecodeOp::TableStruct {
                            struct_idx: sidx,
                            recursive: rec,
                            tid: concrete,
                        },
                        CustomDecodeKey::TableStruct {
                            struct_idx: sidx,
                            recursive: rec,
                        },
                    );
                }
                return (
                    CustomDecodeOp::UnrolledNominal { tid: concrete },
                    CustomDecodeKey::UnrolledNominal { tid: concrete },
                );
            }
            Some(LogicalType::Choice(_)) => {
                if let Some(&cidx) = image.choice_indices.get(&concrete) {
                    return (
                        CustomDecodeOp::TableChoice {
                            choice_idx: cidx,
                            tid: concrete,
                        },
                        CustomDecodeKey::TableChoice { choice_idx: cidx },
                    );
                }
                return (
                    CustomDecodeOp::UnrolledNominal { tid: concrete },
                    CustomDecodeKey::UnrolledNominal { tid: concrete },
                );
            }
            Some(LogicalType::SeqOf(so)) => {
                let len_spec =
                    SeqOfLenDecodeSpec::from_bounds(so.size_lb, so.size_ub, so.size_extensible);
                if ir.rule() == CodegenRule::Uper {
                    match decisions.seq_of_decision(ir, concrete) {
                        SeqOfDecision::BatchBool(bb) => {
                            return (
                                CustomDecodeOp::SeqOfBatchBool {
                                    seq_of_tid: concrete,
                                    elem_tid: so.elem_tid,
                                    plan: *bb,
                                },
                                CustomDecodeKey::SeqOfBatchBool {
                                    direct_bool: bb.direct_bool,
                                    len_spec,
                                },
                            );
                        }
                        SeqOfDecision::BatchInt(bi) => {
                            return (
                                CustomDecodeOp::SeqOfBatchInt {
                                    seq_of_tid: concrete,
                                    plan: *bi,
                                },
                                CustomDecodeKey::SeqOfBatchInt {
                                    scalar: scalar_tag(bi.scalar),
                                    lb: bi.lb,
                                    ub: bi.ub,
                                    len_spec,
                                },
                            );
                        }
                        _ => {}
                    }
                }

                let is_batch_struct = ir.rule() == CodegenRule::Uper
                    && matches!(
                        decisions.seq_of_decision(ir, concrete),
                        SeqOfDecision::BatchStruct(_)
                    );
                if so.static_cap > 0 || is_batch_struct {
                    let helper_id = self.table.outlined_helpers.len();
                    self.table.outlined_helpers.push(OutlinedDecodeHelper {
                        helper_id,
                        seq_of_tid: concrete,
                    });
                    return (
                        CustomDecodeOp::OutlinedHelper {
                            helper_id,
                            seq_of_tid: concrete,
                        },
                        CustomDecodeKey::OutlinedHelper { helper_id },
                    );
                }

                let elem_boxed = so.elem_storage == EdgeStorage::BoxedRef;
                if !elem_boxed {
                    if let Some(&sidx) = image.struct_indices.get(&so.elem_concrete) {
                        self.table.uses_table_slice_helper = true;
                        let rec = model.is_recursive(so.elem_concrete);
                        return (
                            CustomDecodeOp::SeqOfTableStructSlice {
                                seq_of_tid: concrete,
                                elem_tid: so.elem_tid,
                                struct_idx: sidx,
                                recursive: rec,
                            },
                            CustomDecodeKey::SeqOfTableStructSlice {
                                struct_idx: sidx,
                                recursive: rec,
                                len_spec,
                            },
                        );
                    }
                    if let Some(&cidx) = image.choice_indices.get(&so.elem_concrete) {
                        self.table.uses_choice_slice_helper = true;
                        return (
                            CustomDecodeOp::SeqOfTableChoiceSlice {
                                seq_of_tid: concrete,
                                elem_tid: so.elem_tid,
                                choice_idx: cidx,
                            },
                            CustomDecodeKey::SeqOfTableChoiceSlice {
                                choice_idx: cidx,
                                len_spec,
                            },
                        );
                    }
                    let is_unrolled_nominal = match model.logical_type(so.elem_concrete) {
                        Some(LogicalType::Struct(_) | LogicalType::Choice(_)) => true,
                        Some(LogicalType::FlatIeContainer(_)) => {
                            !image.flat_container_indices.contains_key(&so.elem_concrete)
                        }
                        Some(LogicalType::FlatPduEnvelope(_)) => {
                            !image.flat_pdu_env_indices.contains_key(&so.elem_concrete)
                        }
                        _ => false,
                    };
                    if is_unrolled_nominal {
                        return (
                            CustomDecodeOp::SeqOfUnrolledNominalSlice {
                                seq_of_tid: concrete,
                                elem_tid: so.elem_tid,
                                elem_concrete: so.elem_concrete,
                            },
                            CustomDecodeKey::SeqOfUnrolledNominalSlice {
                                elem_concrete: so.elem_concrete,
                                len_spec,
                            },
                        );
                    }
                }

                let elem_cb_idx = self.register_decode_only(ctx, so.elem_tid, elem_boxed);
                self.table.uses_custom_slice_helper = true;
                return (
                    CustomDecodeOp::SeqOfCustomSlice {
                        seq_of_tid: concrete,
                        elem_tid: so.elem_tid,
                        elem_boxed,
                        elem_cb_idx,
                    },
                    CustomDecodeKey::SeqOfCustomSlice {
                        elem_cb_idx,
                        len_spec,
                    },
                );
            }
            _ => {}
        }

        // 4. Tiny scalar/slice leaf (`Null`, extensible `Enumerated`, `OID`, `Real`, etc.).
        let leaf_key = build_leaf_wire_key(model, ir, rt_ir, concrete);
        (
            CustomDecodeOp::LeafValue { tid: concrete },
            CustomDecodeKey::Leaf(leaf_key),
        )
    }

    pub(crate) fn finish(self) -> CustomOpTable {
        self.table
    }
}

/// Records any nominal codec [`TypeId`] directly invoked when encoding or decoding `tid`
/// (unwrapping `Alias`, `FlatSingleIeList`, and `SeqOf`).
pub(crate) fn mark_internal_codec_dep(
    model: &DataModel,
    ir: &RuleIrView<'_>,
    out: &mut BTreeSet<TypeId>,
    mut tid: TypeId,
) {
    for _ in 0..64 {
        tid = ir.resolve_alias(tid);
        match model.logical_type(tid) {
            Some(
                LogicalType::FlatIeContainer(_)
                | LogicalType::FlatChoiceExt(_)
                | LogicalType::FlatPduEnvelope(_)
                | LogicalType::Struct(_)
                | LogicalType::Choice(_)
                | LogicalType::Enum(_),
            ) => {
                out.insert(tid);
                break;
            }
            Some(LogicalType::FlatSingleIeList(s)) => {
                tid = s.inner_tid;
            }
            Some(LogicalType::SeqOf(so)) => {
                tid = so.elem_tid;
            }
            _ => break,
        }
    }
}

#[inline]
const fn scalar_tag(s: IntScalar) -> u8 {
    match s {
        IntScalar::U8 => 0,
        IntScalar::U16 => 1,
        IntScalar::U32 => 2,
        IntScalar::U64 => 3,
        IntScalar::I8 => 4,
        IntScalar::I16 => 5,
        IntScalar::I32 => 6,
        IntScalar::I64 => 7,
        IntScalar::I128 => 8,
    }
}

#[inline]
const fn bit_string_scalar_tag(bits: u32) -> u8 {
    if bits <= 8 {
        0 // u8
    } else if bits <= 16 {
        1 // u16
    } else if bits <= 32 {
        2 // u32
    } else if bits <= 64 {
        3 // u64
    } else {
        9 // u128
    }
}

/// Computes the canonical value type key for `(raw_tid, boxed)`.
pub(crate) fn canonical_type_key(
    model: &DataModel,
    ir: &RuleIrView<'_>,
    raw_tid: TypeId,
    boxed: bool,
) -> CanonicalTypeKey {
    let tid = ir.resolve_alias(raw_tid);
    let inner = match model.logical_type(tid) {
        Some(
            LogicalType::FlatIeContainer(_)
            | LogicalType::FlatChoiceExt(_)
            | LogicalType::FlatPduEnvelope(_)
            | LogicalType::FlatEmptyExt
            | LogicalType::Struct(_)
            | LogicalType::Choice(_)
            | LogicalType::Enum(_)
            | LogicalType::KeyedOpenType(_),
        ) => CanonicalTypeKey::Nominal(tid),
        Some(LogicalType::FlatSingleIeList(s)) => {
            CanonicalTypeKey::Slice(Box::new(canonical_type_key(model, ir, s.inner_tid, false)))
        }
        Some(LogicalType::SeqOf(so)) => {
            let elem_boxed = so.elem_storage == EdgeStorage::BoxedRef;
            let elem_key = canonical_type_key(model, ir, so.elem_tid, elem_boxed);
            if so.static_cap > 0 {
                CanonicalTypeKey::FixedVec(Box::new(elem_key), so.static_cap)
            } else {
                CanonicalTypeKey::Slice(Box::new(elem_key))
            }
        }
        Some(LogicalType::Leaf(kind)) => match kind {
            TypeKind::Boolean => CanonicalTypeKey::Bool,
            TypeKind::Null => CanonicalTypeKey::Unit,
            TypeKind::Integer => CanonicalTypeKey::Scalar(scalar_tag(ir.int_scalar_for(tid))),
            TypeKind::BitString => {
                if let Some(bits) = ir.inline_bit_string(tid) {
                    CanonicalTypeKey::Scalar(bit_string_scalar_tag(bits))
                } else {
                    CanonicalTypeKey::BitSlice
                }
            }
            TypeKind::OctetString => {
                if let Some(n) = ir.inline_octet_string(tid) {
                    CanonicalTypeKey::InlineBytes(n)
                } else {
                    CanonicalTypeKey::ByteSlice
                }
            }
            TypeKind::NumericString
            | TypeKind::PrintableString
            | TypeKind::VisibleString
            | TypeKind::IA5String
            | TypeKind::BmpString
            | TypeKind::UniversalString
            | TypeKind::Utf8String
            | TypeKind::OtherString => CanonicalTypeKey::StrSlice,
            TypeKind::ObjectIdentifier
            | TypeKind::RelativeOid
            | TypeKind::Real
            | TypeKind::External
            | TypeKind::OpenType => CanonicalTypeKey::ByteSlice,
            _ => CanonicalTypeKey::Unit,
        },
        _ => CanonicalTypeKey::Unit,
    };
    if boxed {
        CanonicalTypeKey::Ref(Box::new(inner))
    } else {
        inner
    }
}

fn build_leaf_wire_key(
    model: &DataModel,
    ir: &RuleIrView<'_>,
    rt_ir: &RuntimeIrBuilder,
    concrete: TypeId,
) -> LeafWireKey {
    match model.logical_type(concrete) {
        Some(LogicalType::Enum(_) | LogicalType::KeyedOpenType(_)) => {
            LeafWireKey::Nominal(concrete)
        }
        Some(LogicalType::FlatEmptyExt) => LeafWireKey::FlatEmptyExt,
        Some(LogicalType::FlatSingleIeList(s)) => {
            let ub_opt = (s.ub != u32::MAX).then_some(s.ub);
            LeafWireKey::FlatSingleIeList {
                ie_id: s.ie_id,
                criticality: s.criticality,
                key_u8: s.key_u8,
                len_dec: SeqOfLenDecodeSpec::from_bounds(s.lb, ub_opt, s.size_extensible),
                inner_ty: canonical_type_key(model, ir, s.inner_tid, false),
            }
        }
        Some(LogicalType::Leaf(kind)) => match kind {
            TypeKind::Boolean => LeafWireKey::Bool,
            TypeKind::Null => LeafWireKey::Null,
            TypeKind::Integer => {
                let scalar = scalar_tag(ir.int_scalar_for(concrete));
                match ir.rule() {
                    CodegenRule::Aper => {
                        let d = ir.raw_aper_desc(concrete).unwrap();
                        let wide = if d.payload_start != NO_PAYLOAD {
                            ir.wide_range(WideRangeId::new(d.payload_start))
                                .map(|w| (w.lb, w.ub))
                        } else {
                            None
                        };
                        let regime_norm = match d.regime() {
                            Some(AperRegime::ZeroBits) => 1,
                            Some(
                                AperRegime::ConstrainedBitField
                                | AperRegime::OneOctetAligned
                                | AperRegime::TwoOctetAligned
                                | AperRegime::IndefiniteAligned,
                            ) => 2,
                            Some(AperRegime::SemiConstrained) => 3,
                            Some(AperRegime::NormallySmall) => 4,
                            _ => 5,
                        };
                        LeafWireKey::IntAper {
                            ext: d.is_extensible(),
                            regime: regime_norm,
                            wide,
                            lb: if wide.is_some() { 0 } else { d.lb_or_aux },
                            range: if regime_norm == 2 && wide.is_none() {
                                d.range_or_ub
                            } else {
                                0
                            },
                            scalar,
                        }
                    }
                    CodegenRule::Uper => {
                        let d = ir.raw_uper_desc(concrete).unwrap();
                        let wide = if d.payload_start != NO_PAYLOAD {
                            ir.wide_range(WideRangeId::new(d.payload_start))
                                .map(|w| (w.lb, w.ub))
                        } else {
                            None
                        };
                        let regime_norm = match d.regime() {
                            Some(UperRegime::ZeroBits) => 1,
                            Some(UperRegime::ConstrainedBitField) => 2,
                            Some(UperRegime::SemiConstrained) => 3,
                            Some(UperRegime::NormallySmall) => 4,
                            _ => 5,
                        };
                        LeafWireKey::IntUper {
                            ext: d.is_extensible(),
                            regime: regime_norm,
                            wide,
                            lb: if wide.is_some() { 0 } else { d.lb_or_aux },
                            range: if regime_norm == 2 && wide.is_none() {
                                d.range_or_ub
                            } else {
                                0
                            },
                            scalar,
                        }
                    }
                }
            }
            TypeKind::BitString => {
                if let Some(bits) = ir.inline_bit_string(concrete) {
                    LeafWireKey::BitStringInline(bits)
                } else {
                    let (lb, ub, ext) = ir.size_bounds(concrete);
                    LeafWireKey::BitStringSlice { lb, ub, ext }
                }
            }
            TypeKind::OctetString => {
                if let Some(n) = ir.inline_octet_string(concrete) {
                    LeafWireKey::OctetStringInline(n)
                } else {
                    let (lb, ub, ext) = ir.size_bounds(concrete);
                    LeafWireKey::ByteSlice { lb, ub, ext }
                }
            }
            TypeKind::ObjectIdentifier
            | TypeKind::RelativeOid
            | TypeKind::Real
            | TypeKind::External => LeafWireKey::ByteSlice {
                lb: 0,
                ub: None,
                ext: false,
            },
            TypeKind::Utf8String | TypeKind::OtherString => LeafWireKey::Utf8String,
            TypeKind::BmpString | TypeKind::UniversalString if ir.rule() == CodegenRule::Uper => {
                LeafWireKey::Utf8String
            }
            TypeKind::NumericString
            | TypeKind::PrintableString
            | TypeKind::VisibleString
            | TypeKind::IA5String
            | TypeKind::BmpString
            | TypeKind::UniversalString => {
                let (lb, ub, ext) = ir.size_bounds(concrete);
                let alphabet = rt_ir.remapped_alphabet(ir, concrete).map(AlphabetId::as_u32);
                LeafWireKey::KnownMultiplierStr {
                    kind: *kind as u8,
                    lb,
                    ub,
                    ext,
                    alphabet,
                }
            }
            TypeKind::OpenType => LeafWireKey::UnkeyedOpenType,
            _ => LeafWireKey::Null,
        },
        _ => LeafWireKey::Null,
    }
}

fn build_encode_key(
    model: &DataModel,
    ir: &RuleIrView<'_>,
    decisions: &CodecDecisions,
    rt_ir: &RuntimeIrBuilder,
    raw_tid: TypeId,
    boxed: bool,
) -> CustomEncodeKey {
    let tid = ir.resolve_alias(raw_tid);
    let inner = match model.logical_type(tid) {
        Some(
            LogicalType::Struct(_)
            | LogicalType::Choice(_)
            | LogicalType::Enum(_)
            | LogicalType::FlatIeContainer(_)
            | LogicalType::FlatChoiceExt(_)
            | LogicalType::FlatPduEnvelope(_),
        ) => CustomEncodeKey::Nominal,
        Some(LogicalType::FlatEmptyExt) => CustomEncodeKey::FlatEmptyExt,
        Some(LogicalType::FlatSingleIeList(s)) => {
            let ub_opt = (s.ub != u32::MAX).then_some(s.ub);
            CustomEncodeKey::FlatSingleIeList {
                ie_id: s.ie_id,
                criticality: s.criticality,
                key_u8: s.key_u8,
                pred_id: (tid.as_u32().wrapping_mul(37)) & 1023,
                len_enc: SeqOfLenEncodeSpec::from_bounds(s.lb, ub_opt, s.size_extensible),
                inner: Box::new(build_encode_key(
                    model,
                    ir,
                    decisions,
                    rt_ir,
                    s.inner_tid,
                    false,
                )),
            }
        }
        Some(LogicalType::SeqOf(so)) => {
            let len_enc =
                SeqOfLenEncodeSpec::from_bounds(so.size_lb, so.size_ub, so.size_extensible);
            let elem_boxed = so.elem_storage == EdgeStorage::BoxedRef;
            let elem_kind = if ir.rule() == CodegenRule::Uper {
                match decisions.seq_of_decision(ir, tid) {
                    SeqOfDecision::BatchBool(bb) => SeqOfElemEncodeKey::BatchBool {
                        direct_bool: bb.direct_bool,
                        elem_ty: canonical_type_key(model, ir, so.elem_tid, elem_boxed),
                    },
                    SeqOfDecision::BatchInt(bi) => SeqOfElemEncodeKey::BatchInt {
                        scalar: scalar_tag(bi.scalar),
                        lb: bi.lb,
                        ub: bi.ub,
                    },
                    SeqOfDecision::BatchStruct(bs) => SeqOfElemEncodeKey::BatchStruct {
                        elem_tid: bs.elem_tid,
                        stride_bits: bs.stride_bits,
                    },
                    _ => SeqOfElemEncodeKey::Loop(Box::new(build_encode_key(
                        model,
                        ir,
                        decisions,
                        rt_ir,
                        so.elem_tid,
                        elem_boxed,
                    ))),
                }
            } else {
                SeqOfElemEncodeKey::Loop(Box::new(build_encode_key(
                    model,
                    ir,
                    decisions,
                    rt_ir,
                    so.elem_tid,
                    elem_boxed,
                )))
            };
            CustomEncodeKey::SeqOf {
                is_static_cap: so.static_cap > 0,
                len_enc,
                elem_kind,
            }
        }
        _ => CustomEncodeKey::Leaf(build_leaf_wire_key(model, ir, rt_ir, tid)),
    };
    if boxed {
        CustomEncodeKey::Boxed(Box::new(inner))
    } else {
        inner
    }
}
