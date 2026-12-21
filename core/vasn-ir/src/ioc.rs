//! Dual-strategy Structure-of-Arrays (SoA) Information Object Class (IOC) dispatch tables.
//!
//! Designed for 3GPP S1AP (`ProcedureCode`, `ProtocolIE-ID`, `ProtocolExtensionID`) and general
//! ITU-T X.681/X.682 table & component-relation constraints:
//! - [`IocDispatchKind::DenseLut`]: O(1) direct table index for dense ranges (e.g., `ProcedureCode 0..255`).
//! - [`IocDispatchKind::SimdSoaU16`]: Contiguous sorted `&[u16]` key slice + parallel `&[TypeId]`
//!   designed for direct SIMD 16-bit parallel matching in `vasn-simd` (Phase 3), with a clean
//!   `no_std` scalar binary-search fallback here.
//! - [`IocDispatchKind::SortedI64`]: General sorted `&[i64]` key slice + parallel `&[TypeId]`
//!   for negative or wide (> 16-bit) integer keys.
//! - [`IocDispatchKind::Empty`]: Empty object set (always yields unknown).

#[cfg(feature = "alloc")]
use alloc::vec::Vec;

use crate::ids::{IocSetId, TypeId};

/// Sentinel value for [`IocSetEntry::criticalities_start`] when an IOC set has no criticality column.
pub const NO_CRITICALITIES: u32 = u32::MAX;

/// Canonical 3GPP `PRESENCE mandatory` tag in [`IocTables::presences`].
pub const PRESENCE_MANDATORY: u8 = 0;
/// Canonical 3GPP `PRESENCE optional` tag in [`IocTables::presences`].
pub const PRESENCE_OPTIONAL: u8 = 1;
/// Canonical 3GPP `PRESENCE conditional` tag in [`IocTables::presences`].
pub const PRESENCE_CONDITIONAL: u8 = 2;
/// Sentinel indicating no `&presence` metadata for an IOC slot.
pub const NO_PRESENCE: u8 = u8::MAX;
/// Sentinel indicating no ASN.1 object-set declaration rank for an IOC slot.
pub const NO_DECL_RANK: u16 = u16::MAX;

/// Dispatch strategy for an Information Object Set.
#[repr(u8)]
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum IocDispatchKind {
    /// O(1) direct-indexed lookup table (`key - base` into `types`).
    DenseLut = 0,
    /// Contiguous sorted `&[u16]` keys + parallel `&[TypeId]` for SIMD IE-ID dispatch.
    SimdSoaU16 = 1,
    /// Contiguous sorted `&[i64]` keys + parallel `&[TypeId]` searched via binary search.
    SortedI64 = 2,
    /// Empty Information Object Set (contains 0 objects).
    Empty = 3,
}

impl IocDispatchKind {
    /// Converts a raw `u8` discriminant into an [`IocDispatchKind`].
    #[inline]
    pub const fn try_from_u8(raw: u8) -> Option<Self> {
        match raw {
            0 => Some(Self::DenseLut),
            1 => Some(Self::SimdSoaU16),
            2 => Some(Self::SortedI64),
            3 => Some(Self::Empty),
            _ => None,
        }
    }

    /// Returns the raw `u8` discriminant.
    #[inline]
    pub const fn as_u8(self) -> u8 {
        self as u8
    }
}

/// 24-byte `#[repr(C)]` dispatch descriptor for one Information Object Set (zero implicit padding).
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct IocSetEntry {
    /// Discriminant of [`IocDispatchKind`].
    pub kind: u8,
    /// `0` if non-extensible; `1` if extensible (`...`).
    pub extensible: u8,
    /// Relative member index offset to the `@key` sibling field (e.g., `-2` in `ProtocolIE-Field`).
    pub key_member_offset: i16,
    /// Explicit zero padding for 4-byte alignment.
    pub _pad: u32,
    /// For `DenseLut`: inclusive base key (`u32`).
    /// For `SimdSoaU16`: start index into `keys_u16`.
    /// For `SortedI64`: start index into `keys_i64`.
    pub base_or_keys_start: u32,
    /// Start index into `types: &[TypeId]`.
    pub types_start: u32,
    /// Number of entries in this object set's LUT or key/type arrays.
    pub count: u32,
    /// Optional start index into `criticalities: &[u8]`, or [`NO_CRITICALITIES`] (`u32::MAX`).
    pub criticalities_start: u32,
}

impl IocSetEntry {
    /// Decodes [`Self::kind`] into [`IocDispatchKind`].
    #[inline]
    pub const fn dispatch_kind(&self) -> Option<IocDispatchKind> {
        IocDispatchKind::try_from_u8(self.kind)
    }

    /// Returns `true` if this Information Object Set is extensible (`...`).
    #[inline]
    pub const fn is_extensible(&self) -> bool {
        self.extensible != 0
    }

    /// Returns `true` if this set carries a parallel criticality array.
    #[inline]
    pub const fn has_criticalities(&self) -> bool {
        self.criticalities_start != NO_CRITICALITIES
    }
}

/// Outcome of looking up a key in an [`IocTables`] object set.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum IocLookupResult {
    /// Key matched a registered object with the given concrete open-type [`TypeId`].
    Matched(TypeId),
    /// Key was not found, and the object set is extensible (`...`), so callers may preserve/skip raw open-type bytes.
    UnknownExtensible,
    /// Key was not found, and the object set is non-extensible (or `set_id` is invalid).
    UnknownReject,
}

/// Borrowed zero-copy view of all SoA Information Object Class dispatch tables.
#[derive(Copy, Clone, Debug, Default)]
pub struct IocTables<'a> {
    /// Object set descriptors indexed by [`IocSetId`].
    pub sets: &'a [IocSetEntry],
    /// Contiguous sorted `u16` key pool for [`IocDispatchKind::SimdSoaU16`].
    pub keys_u16: &'a [u16],
    /// Contiguous sorted `i64` key pool for [`IocDispatchKind::SortedI64`].
    pub keys_i64: &'a [i64],
    /// Parallel target [`TypeId`] pool indexed by [`IocSetEntry::types_start`].
    pub types: &'a [TypeId],
    /// Optional parallel criticality pool (e.g., S1AP `reject=0`, `ignore=1`, `notify=2`).
    pub criticalities: &'a [u8],
    /// Optional parallel 3GPP `&presence` pool (`0=mandatory, 1=optional, 2=conditional, 255=none`),
    /// either empty or strictly aligned 1-to-1 with [`Self::types`].
    pub presences: &'a [u8],
    /// Optional parallel ASN.1 object-set declaration rank pool (`0..N`, `u16::MAX=none`),
    /// either empty or strictly aligned 1-to-1 with [`Self::types`] (3GPP TS 36.413 §9.3.0 / TS 38.413 §9.4.0).
    pub decl_ranks: &'a [u16],
}

impl<'a> IocTables<'a> {
    /// Returns an empty [`IocTables`] view.
    #[inline]
    pub const fn empty() -> Self {
        Self {
            sets: &[],
            keys_u16: &[],
            keys_i64: &[],
            types: &[],
            criticalities: &[],
            presences: &[],
            decl_ranks: &[],
        }
    }

    /// Returns the [`IocSetEntry`] for `set_id`, if valid and in bounds.
    #[inline]
    pub fn set(&self, set_id: IocSetId) -> Option<&'a IocSetEntry> {
        if !set_id.is_valid() {
            return None;
        }
        self.sets.get(set_id.index())
    }

    /// Returns the contiguous sorted `&[u16]` key slice for a [`IocDispatchKind::SimdSoaU16`] set.
    ///
    /// Phase 3 `vasn-simd` operators consume this slice directly for vectorized IE-ID matching.
    #[inline]
    pub fn keys_u16_slice(&self, set_id: IocSetId) -> Option<&'a [u16]> {
        let set = self.set(set_id)?;
        if set.dispatch_kind()? != IocDispatchKind::SimdSoaU16 {
            return None;
        }
        let start = set.base_or_keys_start as usize;
        let end = start.checked_add(set.count as usize)?;
        self.keys_u16.get(start..end)
    }

    /// Returns the contiguous sorted `&[i64]` key slice for a [`IocDispatchKind::SortedI64`] set.
    #[inline]
    pub fn keys_i64_slice(&self, set_id: IocSetId) -> Option<&'a [i64]> {
        let set = self.set(set_id)?;
        if set.dispatch_kind()? != IocDispatchKind::SortedI64 {
            return None;
        }
        let start = set.base_or_keys_start as usize;
        let end = start.checked_add(set.count as usize)?;
        self.keys_i64.get(start..end)
    }

    /// Returns the parallel `&[TypeId]` slice for `set_id`.
    #[inline]
    pub fn types_slice(&self, set_id: IocSetId) -> Option<&'a [TypeId]> {
        let set = self.set(set_id)?;
        let start = set.types_start as usize;
        let end = start.checked_add(set.count as usize)?;
        self.types.get(start..end)
    }

    /// Returns the optional parallel `&[u8]` criticalities slice for `set_id`.
    #[inline]
    pub fn criticalities_slice(&self, set_id: IocSetId) -> Option<&'a [u8]> {
        let set = self.set(set_id)?;
        if !set.has_criticalities() {
            return None;
        }
        let start = set.criticalities_start as usize;
        let end = start.checked_add(set.count as usize)?;
        self.criticalities.get(start..end)
    }

    /// Returns the optional parallel `&[u8]` 3GPP presence slice for `set_id`.
    #[inline]
    pub fn presences_slice(&self, set_id: IocSetId) -> Option<&'a [u8]> {
        if self.presences.is_empty() {
            return None;
        }
        let set = self.set(set_id)?;
        let start = set.types_start as usize;
        let end = start.checked_add(set.count as usize)?;
        self.presences.get(start..end)
    }

    /// Returns the optional parallel `&[u16]` ASN.1 declaration-rank slice for `set_id`.
    #[inline]
    pub fn decl_ranks_slice(&self, set_id: IocSetId) -> Option<&'a [u16]> {
        if self.decl_ranks.is_empty() {
            return None;
        }
        let set = self.set(set_id)?;
        let start = set.types_start as usize;
        let end = start.checked_add(set.count as usize)?;
        self.decl_ranks.get(start..end)
    }

    /// Looks up `key` in `set_id` using the set's configured dispatch strategy (`no_std` scalar path).
    #[inline]
    pub fn lookup(&self, set_id: IocSetId, key: i64) -> IocLookupResult {
        self.lookup_with_index(set_id, key).0
    }

    /// Looks up `key` in `set_id`, returning both the [`IocLookupResult`] and the matched slot
    /// index within the set's parallel arrays (useful for retrieving matching criticality).
    #[inline]
    pub fn lookup_with_index(
        &self,
        set_id: IocSetId,
        key: i64,
    ) -> (IocLookupResult, Option<usize>) {
        let Some(set) = self.set(set_id) else {
            return (IocLookupResult::UnknownReject, None);
        };
        let unknown = if set.is_extensible() {
            IocLookupResult::UnknownExtensible
        } else {
            IocLookupResult::UnknownReject
        };
        let Some(kind) = set.dispatch_kind() else {
            return (IocLookupResult::UnknownReject, None);
        };

        match kind {
            IocDispatchKind::Empty => (unknown, None),
            IocDispatchKind::DenseLut => {
                if key < 0 {
                    return (unknown, None);
                }
                let k = key as u64;
                let base = set.base_or_keys_start as u64;
                if k < base {
                    return (unknown, None);
                }
                let offset = k - base;
                if offset >= set.count as u64 {
                    return (unknown, None);
                }
                let pos = offset as usize;
                let Some(types) = self.types_slice(set_id) else {
                    return (IocLookupResult::UnknownReject, None);
                };
                match types.get(pos).copied() {
                    Some(tid) if tid.is_valid() => (IocLookupResult::Matched(tid), Some(pos)),
                    _ => (unknown, None),
                }
            }
            IocDispatchKind::SimdSoaU16 => {
                if key < 0 || key > u16::MAX as i64 {
                    return (unknown, None);
                }
                let Some(keys) = self.keys_u16_slice(set_id) else {
                    return (IocLookupResult::UnknownReject, None);
                };
                let Some(types) = self.types_slice(set_id) else {
                    return (IocLookupResult::UnknownReject, None);
                };
                let target = key as u16;
                match keys.binary_search(&target) {
                    Ok(pos) => match types.get(pos).copied() {
                        Some(tid) if tid.is_valid() => (IocLookupResult::Matched(tid), Some(pos)),
                        _ => (unknown, None),
                    },
                    Err(_) => (unknown, None),
                }
            }
            IocDispatchKind::SortedI64 => {
                let Some(keys) = self.keys_i64_slice(set_id) else {
                    return (IocLookupResult::UnknownReject, None);
                };
                let Some(types) = self.types_slice(set_id) else {
                    return (IocLookupResult::UnknownReject, None);
                };
                match keys.binary_search(&key) {
                    Ok(pos) => match types.get(pos).copied() {
                        Some(tid) if tid.is_valid() => (IocLookupResult::Matched(tid), Some(pos)),
                        _ => (unknown, None),
                    },
                    Err(_) => (unknown, None),
                }
            }
        }
    }

    /// Looks up `key` in `set_id` and returns both the lookup result and optional criticality byte.
    #[inline]
    pub fn lookup_with_criticality(
        &self,
        set_id: IocSetId,
        key: i64,
    ) -> (IocLookupResult, Option<u8>) {
        let (res, pos) = self.lookup_with_index(set_id, key);
        let crit = pos.and_then(|idx| self.criticalities_slice(set_id)?.get(idx).copied());
        (res, crit)
    }
}

/// Owned heap-allocated counterpart to [`IocTables`] (available behind `feature = "alloc"`).
#[cfg(feature = "alloc")]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OwnedIocTables {
    /// Object set descriptors indexed by [`IocSetId`].
    pub sets: Vec<IocSetEntry>,
    /// Contiguous sorted `u16` key pool for [`IocDispatchKind::SimdSoaU16`].
    pub keys_u16: Vec<u16>,
    /// Contiguous sorted `i64` key pool for [`IocDispatchKind::SortedI64`].
    pub keys_i64: Vec<i64>,
    /// Parallel target [`TypeId`] pool.
    pub types: Vec<TypeId>,
    /// Optional parallel criticality pool.
    pub criticalities: Vec<u8>,
    /// Optional parallel 3GPP `&presence` pool aligned with [`Self::types`].
    pub presences: Vec<u8>,
    /// Optional parallel ASN.1 object-set declaration-rank pool aligned with [`Self::types`].
    pub decl_ranks: Vec<u16>,
}

#[cfg(feature = "alloc")]
impl OwnedIocTables {
    /// Returns a borrowed zero-copy [`IocTables`] view over the owned buffers.
    #[inline]
    pub fn as_view(&self) -> IocTables<'_> {
        IocTables {
            sets: &self.sets,
            keys_u16: &self.keys_u16,
            keys_i64: &self.keys_i64,
            types: &self.types,
            criticalities: &self.criticalities,
            presences: &self.presences,
            decl_ranks: &self.decl_ranks,
        }
    }
}

const _: () = {
    assert!(core::mem::size_of::<IocSetEntry>() == 24);
    assert!(core::mem::align_of::<IocSetEntry>() == 4);
};
