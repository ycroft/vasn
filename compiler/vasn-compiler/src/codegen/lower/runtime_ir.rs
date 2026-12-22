//! On-demand runtime-pruned `.rodata` IR table builder (`RuntimeIrTables`).
//!
//! Replaces the legacy eager `CompactedIr` pass by registering ONLY `AperTypeDesc` / `UperTypeDesc`,
//! `WideRangeEntry`, and custom `AlphabetEntry` records actually referenced at runtime by
//! `TableImage` or generated string codecs.

use std::collections::BTreeMap;

use vasn_ir::{
    AlphabetEntry, AlphabetId, AperTypeDesc, NO_PAYLOAD, TypeFlags, TypeId, TypeKind, UperTypeDesc,
    WideRangeEntry, WideRangeId,
};

use crate::codegen::ir_view::RuleIrView;
use crate::codegen::model::DataModel;
use crate::codegen::profile::CodegenRule;

/// Minimal runtime-pruned `.rodata` IR slice bundle emitted into generated APER/UPER modules.
///
/// Only tables actually read at runtime by `vasn_codec_{aper,uper}::table` or generated
/// custom-alphabet string codecs are populated:
/// - `aper_types` (APER only, alias-resolved & deduplicated for Table-engine schemas)
/// - `uper_types` (UPER only, alias-resolved & deduplicated for Table-engine leaf fields)
/// - `wide_ranges` (only wide integer bounds referenced by surviving `aper_types` / `uper_types`)
/// - `alphabets` / `alphabet_chars` (custom permitted alphabets referenced at runtime)
#[derive(Clone, Debug, Default)]
pub struct RuntimeIrTables {
    /// Surviving APER type descriptors referenced by `APER_TABLE_SCHEMA` at runtime.
    pub aper_types: Vec<AperTypeDesc>,
    /// Surviving UPER type descriptors referenced by `UPER_TABLE_SCHEMA` at runtime.
    pub uper_types: Vec<UperTypeDesc>,
    /// Surviving wide integer range entries referenced by surviving `aper_types`/`uper_types`.
    pub wide_ranges: Vec<WideRangeEntry>,
    /// Custom permitted alphabets referenced at runtime (table engine or unrolled strings).
    pub alphabets: Vec<AlphabetEntry>,
    /// Canonical codepoints referenced by [`Self::alphabets`].
    pub alphabet_chars: Vec<u32>,
}

type AperTypeDedupKey = (i64, u32, u32, u16, u8, u8, u8, u8);
type UperTypeDedupKey = (i64, u32, u32, u16, u8, u8, u8);

/// Incremental builder for [`RuntimeIrTables`] with exact deduplication and ID remapping.
pub(crate) struct RuntimeIrBuilder {
    tables: RuntimeIrTables,
    alphabet_remaps: BTreeMap<AlphabetId, AlphabetId>,
    aper_type_dedup: BTreeMap<AperTypeDedupKey, TypeId>,
    uper_type_dedup: BTreeMap<UperTypeDedupKey, TypeId>,
    wide_range_dedup: BTreeMap<(i128, i128), u32>,
}

impl RuntimeIrBuilder {
    /// Initializes the builder, collecting all custom permitted alphabets referenced by reachable
    /// known-multiplier strings in ascending `model.reachable` order.
    pub(crate) fn new(model: &DataModel, ir: &RuleIrView<'_>) -> Self {
        let mut tables = RuntimeIrTables::default();
        let mut alphabet_remaps: BTreeMap<AlphabetId, AlphabetId> = BTreeMap::new();

        for &tid in &model.reachable {
            let Some(old_aid) = ir.direct_custom_alphabet_id(tid) else {
                continue;
            };
            if alphabet_remaps.contains_key(&old_aid) {
                continue;
            }
            let Some(&entry) = ir.alphabet(old_aid) else {
                continue;
            };
            let new_chars_start = tables.alphabet_chars.len() as u32;
            if let Some(slice) = ir.alphabet_chars(old_aid) {
                tables.alphabet_chars.extend_from_slice(slice);
            }
            let new_aid = AlphabetId::new(tables.alphabets.len() as u32);
            tables.alphabets.push(AlphabetEntry {
                chars_start: new_chars_start,
                ..entry
            });
            alphabet_remaps.insert(old_aid, new_aid);
        }

        Self {
            tables,
            alphabet_remaps,
            aper_type_dedup: BTreeMap::new(),
            uper_type_dedup: BTreeMap::new(),
            wide_range_dedup: BTreeMap::new(),
        }
    }

    /// Returns the remapped runtime [`AlphabetId`] for a known-multiplier string `tid`, if any.
    #[inline]
    pub(crate) fn remapped_alphabet(&self, ir: &RuleIrView<'_>, tid: TypeId) -> Option<AlphabetId> {
        let old_aid = ir.custom_alphabet_id(tid)?;
        self.alphabet_remaps.get(&old_aid).copied()
    }

    /// Registers a wide integer range in `tables.wide_ranges`, deduplicated by `(lb, ub)`.
    fn register_wide_range(&mut self, ir: &RuleIrView<'_>, orig_wide_idx: u32) -> u32 {
        if orig_wide_idx == NO_PAYLOAD {
            return NO_PAYLOAD;
        }
        let Some(&wr) = ir.wide_range(WideRangeId::new(orig_wide_idx)) else {
            return NO_PAYLOAD;
        };
        if let Some(&existing) = self.wide_range_dedup.get(&(wr.lb, wr.ub)) {
            return existing;
        }
        let idx = self.tables.wide_ranges.len() as u32;
        self.tables.wide_ranges.push(wr);
        self.wide_range_dedup.insert((wr.lb, wr.ub), idx);
        idx
    }

    /// Remaps an original `AlphabetId` payload slot into `tables.alphabets`.
    fn remap_alphabet_slot(&self, orig_alpha_idx: u32) -> u32 {
        if orig_alpha_idx == NO_PAYLOAD {
            return NO_PAYLOAD;
        }
        self.alphabet_remaps
            .get(&AlphabetId::new(orig_alpha_idx))
            .map_or(NO_PAYLOAD, |aid| aid.as_u32())
    }

    /// Resolves aliases, normalizes unread metadata fields, remaps wide ranges / custom alphabets,
    /// and registers a deduplicated `AperTypeDesc` in `tables.aper_types`.
    pub(crate) fn register_aper_type(&mut self, ir: &RuleIrView<'_>, raw_tid: TypeId) -> TypeId {
        debug_assert_eq!(ir.rule(), CodegenRule::Aper);
        let concrete = ir.resolve_alias(raw_tid);
        let mut d = *ir
            .raw_aper_desc(concrete)
            .expect("register_aper_type requires valid concrete APER TypeId");

        // Clear compile-time/planner-only fields never read by `vasn_codec_aper::table`.
        d.fixed_bit_width = 0;
        d.static_cap = 0;
        d.ext_count = 0;
        d.bit_width = 0;
        d.emit_mode = 0;
        d._reserved = 0;
        d.storage_repr = 0;

        match d.type_kind() {
            Some(TypeKind::Sequence | TypeKind::Set) => {
                // `vasn_codec_aper::table` reads only `kind`, `is_extensible()`, and `preamble_bits`.
                d.lb_or_aux = 0;
                d.payload_start = NO_PAYLOAD;
                d.range_or_ub = 0;
                d.payload_count = 0;
                d.aper_regime = 0;
                d.flags &= TypeFlags::EXTENSIBLE;
            }
            Some(TypeKind::Integer) => {
                d.payload_start = self.register_wide_range(ir, d.payload_start);
                d.payload_count = 0;
                d.preamble_bits = 0;
            }
            Some(TypeKind::Enumerated) => {
                d.lb_or_aux = 0;
                d.payload_start = NO_PAYLOAD;
                d.range_or_ub = 0;
                d.aper_regime = 0;
                d.flags &= TypeFlags::EXTENSIBLE;
                d.preamble_bits = 0;
            }
            Some(TypeKind::Boolean) => {
                d.lb_or_aux = 0;
                d.payload_start = NO_PAYLOAD;
                d.range_or_ub = 0;
                d.payload_count = 0;
                d.flags = 0;
                d.aper_regime = 0;
                d.preamble_bits = 0;
            }
            Some(TypeKind::BitString | TypeKind::OctetString) => {
                d.payload_start = NO_PAYLOAD;
                d.payload_count = 0;
                d.aper_regime = 0;
                d.flags &= TypeFlags::EXTENSIBLE | TypeFlags::HAS_SIZE_CONSTRAINT;
                d.preamble_bits = 0;
            }
            Some(k) if k.is_known_multiplier_string() => {
                d.payload_start = self.remap_alphabet_slot(d.payload_start);
                d.payload_count = 0;
                d.aper_regime = 0;
                d.flags &= TypeFlags::EXTENSIBLE | TypeFlags::HAS_SIZE_CONSTRAINT;
                d.preamble_bits = 0;
            }
            Some(TypeKind::Utf8String | TypeKind::OtherString) => {
                d.lb_or_aux = 0;
                d.payload_start = NO_PAYLOAD;
                d.range_or_ub = 0;
                d.payload_count = 0;
                d.flags = 0;
                d.aper_regime = 0;
                d.preamble_bits = 0;
            }
            _ => {
                d.payload_start = NO_PAYLOAD;
                d.payload_count = 0;
                d.preamble_bits = 0;
            }
        }

        let key: AperTypeDedupKey = (
            d.lb_or_aux,
            d.payload_start,
            d.range_or_ub,
            d.payload_count,
            d.kind,
            d.flags,
            d.aper_regime,
            d.preamble_bits,
        );
        if let Some(&existing) = self.aper_type_dedup.get(&key) {
            return existing;
        }
        let new_tid = TypeId::new(self.tables.aper_types.len() as u32);
        self.tables.aper_types.push(d);
        self.aper_type_dedup.insert(key, new_tid);
        new_tid
    }

    /// Resolves aliases, normalizes unread metadata fields, remaps wide ranges / custom alphabets,
    /// and registers a deduplicated `UperTypeDesc` in `tables.uper_types`.
    pub(crate) fn register_uper_type(&mut self, ir: &RuleIrView<'_>, raw_tid: TypeId) -> TypeId {
        debug_assert_eq!(ir.rule(), CodegenRule::Uper);
        let concrete = ir.resolve_alias(raw_tid);
        let mut d = *ir
            .raw_uper_desc(concrete)
            .expect("register_uper_type requires valid concrete UPER TypeId");

        // Clear compile-time/planner-only fields never read by `vasn_codec_uper::table`.
        d.fixed_bit_width = 0;
        d.static_cap = 0;
        d.ext_count = 0;
        d.bit_width = 0;
        d.emit_mode = 0;
        d._reserved = 0;
        d.storage_repr = 0;
        d.preamble_bits = 0;

        match d.type_kind() {
            Some(TypeKind::Integer) => {
                d.payload_start = self.register_wide_range(ir, d.payload_start);
                d.payload_count = 0;
            }
            Some(TypeKind::Enumerated) => {
                d.lb_or_aux = 0;
                d.payload_start = NO_PAYLOAD;
                d.range_or_ub = 0;
                d.uper_regime = 0;
                d.flags &= TypeFlags::EXTENSIBLE;
            }
            Some(TypeKind::Boolean) => {
                d.lb_or_aux = 0;
                d.payload_start = NO_PAYLOAD;
                d.range_or_ub = 0;
                d.payload_count = 0;
                d.flags = 0;
                d.uper_regime = 0;
            }
            Some(TypeKind::BitString | TypeKind::OctetString) => {
                d.payload_start = NO_PAYLOAD;
                d.payload_count = 0;
                d.uper_regime = 0;
                d.flags &= TypeFlags::EXTENSIBLE | TypeFlags::HAS_SIZE_CONSTRAINT;
            }
            Some(
                TypeKind::NumericString
                | TypeKind::PrintableString
                | TypeKind::VisibleString
                | TypeKind::IA5String,
            ) => {
                d.payload_start = self.remap_alphabet_slot(d.payload_start);
                d.payload_count = 0;
                d.uper_regime = 0;
                d.flags &= TypeFlags::EXTENSIBLE | TypeFlags::HAS_SIZE_CONSTRAINT;
            }
            Some(TypeKind::Utf8String) => {
                d.lb_or_aux = 0;
                d.payload_start = NO_PAYLOAD;
                d.range_or_ub = 0;
                d.payload_count = 0;
                d.flags = 0;
                d.uper_regime = 0;
            }
            _ => {
                d.payload_start = NO_PAYLOAD;
                d.payload_count = 0;
            }
        }

        let key: UperTypeDedupKey = (
            d.lb_or_aux,
            d.payload_start,
            d.range_or_ub,
            d.payload_count,
            d.kind,
            d.flags,
            d.uper_regime,
        );
        if let Some(&existing) = self.uper_type_dedup.get(&key) {
            return existing;
        }
        let new_tid = TypeId::new(self.tables.uper_types.len() as u32);
        self.tables.uper_types.push(d);
        self.uper_type_dedup.insert(key, new_tid);
        new_tid
    }

    /// Consumes the builder and returns the finished [`RuntimeIrTables`] and original-to-runtime
    /// [`AlphabetId`] remap map.
    pub(crate) fn finish(self) -> (RuntimeIrTables, BTreeMap<AlphabetId, AlphabetId>) {
        (self.tables, self.alphabet_remaps)
    }
}
