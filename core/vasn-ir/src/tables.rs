//! Top-level borrowed ([`IrTables`]) and owned (`OwnedIrTables`, behind `feature = "alloc"`)
//! container views over a compiled `vasn-ir` schema.

#[cfg(feature = "alloc")]
use alloc::vec::Vec;

#[cfg(feature = "alloc")]
use crate::cold::OwnedDebugMeta;
#[cfg(feature = "alloc")]
use crate::ioc::OwnedIocTables;

use crate::IR_SCHEMA_VERSION;
use crate::cold::DebugMeta;
use crate::hot::{
    AlphabetEntry, AperTypeDesc, EnumValueEntry, ExtGroupEntry, MemberEntry, UperTypeDesc,
    WideRangeEntry,
};
use crate::ids::{AlphabetId, ExtGroupId, MemberId, TypeId, WideRangeId};
use crate::ioc::IocTables;

/// Zero-copy borrowed view of all compiled `vasn-ir` tables.
///
/// Production `no_std` codecs bind static `.rodata` slices directly into an `IrTables<'static>`,
/// while `vasn-compiler` / `vasn-tracer` construct an `OwnedIrTables` and project an `IrTables<'_>`
/// via `as_view()`.
#[derive(Copy, Clone, Debug)]
pub struct IrTables<'a> {
    /// Binary table schema version (must equal [`IR_SCHEMA_VERSION`]).
    pub schema_version: u32,
    /// Hot APER type descriptors indexed by [`TypeId`].
    pub aper_types: &'a [AperTypeDesc],
    /// Hot UPER type descriptors indexed by [`TypeId`].
    pub uper_types: &'a [UperTypeDesc],
    /// Flat member / alternative table indexed by [`MemberId`].
    pub members: &'a [MemberEntry],
    /// X.680 `[[ ... ]]` extension addition group table indexed by [`ExtGroupId`].
    pub ext_groups: &'a [ExtGroupEntry],
    /// Enumeration value table indexed by `payload_start .. payload_start + payload_count + ext_count`.
    pub enum_values: &'a [EnumValueEntry],
    /// Wide (`> 32-bit` range / `i128`) integer bounds indexed by [`WideRangeId`].
    pub wide_ranges: &'a [WideRangeEntry],
    /// Known-multiplier character string permitted alphabets indexed by [`AlphabetId`].
    pub alphabets: &'a [AlphabetEntry],
    /// Sorted canonical Unicode codepoints referenced by [`AlphabetEntry::chars_start`].
    pub alphabet_chars: &'a [u32],
    /// Dual-strategy SoA Information Object Class dispatch tables.
    pub ioc: IocTables<'a>,
    /// Exported / root PDU [`TypeId`]s.
    pub root_types: &'a [TypeId],
    /// Optional cold reflection metadata (`None` in stripped production codecs).
    pub debug: Option<DebugMeta<'a>>,
}

impl Default for IrTables<'_> {
    #[inline]
    fn default() -> Self {
        Self::empty()
    }
}

impl<'a> IrTables<'a> {
    /// Returns an empty [`IrTables`] initialized with [`IR_SCHEMA_VERSION`].
    #[inline]
    pub const fn empty() -> Self {
        Self {
            schema_version: IR_SCHEMA_VERSION,
            aper_types: &[],
            uper_types: &[],
            members: &[],
            ext_groups: &[],
            enum_values: &[],
            wide_ranges: &[],
            alphabets: &[],
            alphabet_chars: &[],
            ioc: IocTables::empty(),
            root_types: &[],
            debug: None,
        }
    }

    /// Returns the APER descriptor for `id`, if valid and in bounds.
    #[inline]
    pub fn aper_type(&self, id: TypeId) -> Option<&'a AperTypeDesc> {
        if !id.is_valid() {
            return None;
        }
        self.aper_types.get(id.index())
    }

    /// Returns the UPER descriptor for `id`, if valid and in bounds.
    #[inline]
    pub fn uper_type(&self, id: TypeId) -> Option<&'a UperTypeDesc> {
        if !id.is_valid() {
            return None;
        }
        self.uper_types.get(id.index())
    }

    /// Returns the [`MemberEntry`] for `id`, if valid and in bounds.
    #[inline]
    pub fn member(&self, id: MemberId) -> Option<&'a MemberEntry> {
        if !id.is_valid() {
            return None;
        }
        self.members.get(id.index())
    }

    /// Returns the [`ExtGroupEntry`] for `id`, if valid and in bounds.
    #[inline]
    pub fn ext_group(&self, id: ExtGroupId) -> Option<&'a ExtGroupEntry> {
        if !id.is_valid() {
            return None;
        }
        self.ext_groups.get(id.index())
    }

    /// Returns the [`WideRangeEntry`] for `id`, if valid and in bounds.
    #[inline]
    pub fn wide_range(&self, id: WideRangeId) -> Option<&'a WideRangeEntry> {
        if !id.is_valid() {
            return None;
        }
        self.wide_ranges.get(id.index())
    }

    /// Returns the [`AlphabetEntry`] for `id`, if valid and in bounds.
    #[inline]
    pub fn alphabet(&self, id: AlphabetId) -> Option<&'a AlphabetEntry> {
        if !id.is_valid() {
            return None;
        }
        self.alphabets.get(id.index())
    }

    /// Returns the sorted canonical codepoints slice for `id`.
    #[inline]
    pub fn alphabet_chars_slice(&self, id: AlphabetId) -> Option<&'a [u32]> {
        let entry = self.alphabet(id)?;
        let start = entry.chars_start as usize;
        let end = start.checked_add(entry.char_count as usize)?;
        self.alphabet_chars.get(start..end)
    }

    /// Returns a contiguous member slice `members[start .. start + count]`.
    #[inline]
    pub fn member_slice(&self, start: u32, count: u16) -> Option<&'a [MemberEntry]> {
        let s = start as usize;
        let e = s.checked_add(usize::from(count))?;
        self.members.get(s..e)
    }

    /// Returns a contiguous enum item slice `enum_values[start .. start + count]`.
    #[inline]
    pub fn enum_slice(&self, start: u32, count: u16) -> Option<&'a [EnumValueEntry]> {
        let s = start as usize;
        let e = s.checked_add(usize::from(count))?;
        self.enum_values.get(s..e)
    }
}

/// Owned heap-allocated builder/storage for compiled `vasn-ir` tables
/// (available behind `feature = "alloc"`).
///
/// Used by `vasn-compiler` and `vasn-tracer` to construct IR in memory without code generation,
/// then borrow as a zero-copy [`IrTables`] via [`Self::as_view`].
#[cfg(feature = "alloc")]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OwnedIrTables {
    /// Binary table schema version (defaults to [`IR_SCHEMA_VERSION`]).
    pub schema_version: u32,
    /// Hot APER type descriptors indexed by [`TypeId`].
    pub aper_types: Vec<AperTypeDesc>,
    /// Hot UPER type descriptors indexed by [`TypeId`].
    pub uper_types: Vec<UperTypeDesc>,
    /// Flat member / alternative table indexed by [`MemberId`].
    pub members: Vec<MemberEntry>,
    /// X.680 `[[ ... ]]` extension addition group table indexed by [`ExtGroupId`].
    pub ext_groups: Vec<ExtGroupEntry>,
    /// Enumeration value table.
    pub enum_values: Vec<EnumValueEntry>,
    /// Wide integer bounds table indexed by [`WideRangeId`].
    pub wide_ranges: Vec<WideRangeEntry>,
    /// Known-multiplier character string permitted alphabets indexed by [`AlphabetId`].
    pub alphabets: Vec<AlphabetEntry>,
    /// Sorted canonical Unicode codepoint pool.
    pub alphabet_chars: Vec<u32>,
    /// Owned SoA IOC dispatch tables.
    pub ioc: OwnedIocTables,
    /// Exported / root PDU [`TypeId`]s.
    pub root_types: Vec<TypeId>,
    /// Optional owned cold reflection metadata.
    pub debug: Option<OwnedDebugMeta>,
}

#[cfg(feature = "alloc")]
impl Default for OwnedIrTables {
    #[inline]
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(feature = "alloc")]
impl OwnedIrTables {
    /// Creates an empty [`OwnedIrTables`] with [`IR_SCHEMA_VERSION`].
    #[inline]
    pub fn new() -> Self {
        Self {
            schema_version: IR_SCHEMA_VERSION,
            aper_types: Vec::new(),
            uper_types: Vec::new(),
            members: Vec::new(),
            ext_groups: Vec::new(),
            enum_values: Vec::new(),
            wide_ranges: Vec::new(),
            alphabets: Vec::new(),
            alphabet_chars: Vec::new(),
            ioc: OwnedIocTables::default(),
            root_types: Vec::new(),
            debug: None,
        }
    }

    /// Borrows this owned table storage as a zero-copy [`IrTables`] view.
    #[inline]
    pub fn as_view(&self) -> IrTables<'_> {
        IrTables {
            schema_version: self.schema_version,
            aper_types: &self.aper_types,
            uper_types: &self.uper_types,
            members: &self.members,
            ext_groups: &self.ext_groups,
            enum_values: &self.enum_values,
            wide_ranges: &self.wide_ranges,
            alphabets: &self.alphabets,
            alphabet_chars: &self.alphabet_chars,
            ioc: self.ioc.as_view(),
            root_types: &self.root_types,
            debug: self.debug.as_ref().map(OwnedDebugMeta::as_view),
        }
    }
}
