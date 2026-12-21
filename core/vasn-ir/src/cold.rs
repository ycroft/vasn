//! Cold reflection & debug metadata physically separated from hot codec descriptors.
//!
//! Production `vasn-codec-aper` and `vasn-codec-uper` paths never touch [`DebugMeta`];
//! `vasn-tracer`, `vasn-compiler-cli`, and `vasn-desktop` use it for zero-copy ASN.1
//! identifier, module, member, enumeration, and IOC set name resolution.

#[cfg(feature = "alloc")]
use alloc::{string::String, vec::Vec};

use crate::ids::{IocSetId, MemberId, StrId, TypeId};

/// 8-byte byte-offset span `[offset .. offset + len]` into [`DebugMeta::strings`].
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct StrSpan {
    /// Start byte offset within the concatenated UTF-8 string pool.
    pub offset: u32,
    /// Byte length within the concatenated UTF-8 string pool.
    pub len: u32,
}

/// Zero-copy borrowed cold reflection metadata pool.
#[derive(Copy, Clone, Debug, Default)]
pub struct DebugMeta<'a> {
    /// Concatenated UTF-8 string pool.
    pub strings: &'a str,
    /// Span table indexed by [`StrId`].
    pub str_spans: &'a [StrSpan],
    /// Type names indexed by [`TypeId`].
    pub type_names: &'a [StrId],
    /// Defining ASN.1 module names indexed by [`TypeId`].
    pub type_modules: &'a [StrId],
    /// Member / alternative names indexed by [`MemberId`].
    pub member_names: &'a [StrId],
    /// Enumeration identifier names indexed by `enum_values` slot index.
    pub enum_names: &'a [StrId],
    /// Information Object Set names indexed by [`IocSetId`].
    pub ioc_set_names: &'a [StrId],
    /// Optional ASN.1 key constant identifier names (e.g. `id-MME-UE-S1AP-ID`) parallel to `ioc.types`.
    pub ioc_key_names: &'a [StrId],
}

impl<'a> DebugMeta<'a> {
    /// Returns an empty [`DebugMeta`] view.
    #[inline]
    pub const fn empty() -> Self {
        Self {
            strings: "",
            str_spans: &[],
            type_names: &[],
            type_modules: &[],
            member_names: &[],
            enum_names: &[],
            ioc_set_names: &[],
            ioc_key_names: &[],
        }
    }

    /// Resolves a [`StrId`] to its borrowed `&'a str` slice, returning `None` if invalid or out of bounds.
    #[inline]
    pub fn get_str(&self, id: StrId) -> Option<&'a str> {
        if !id.is_valid() {
            return None;
        }
        let span = self.str_spans.get(id.index())?;
        let start = span.offset as usize;
        let end = start.checked_add(span.len as usize)?;
        self.strings.get(start..end)
    }

    /// Resolves the ASN.1 type name for `id`.
    #[inline]
    pub fn type_name(&self, id: TypeId) -> Option<&'a str> {
        if !id.is_valid() {
            return None;
        }
        let str_id = *self.type_names.get(id.index())?;
        self.get_str(str_id)
    }

    /// Resolves the defining ASN.1 module name for `id`.
    #[inline]
    pub fn type_module(&self, id: TypeId) -> Option<&'a str> {
        if !id.is_valid() {
            return None;
        }
        let str_id = *self.type_modules.get(id.index())?;
        self.get_str(str_id)
    }

    /// Resolves the ASN.1 member or `CHOICE` alternative name for `id`.
    #[inline]
    pub fn member_name(&self, id: MemberId) -> Option<&'a str> {
        if !id.is_valid() {
            return None;
        }
        let str_id = *self.member_names.get(id.index())?;
        self.get_str(str_id)
    }

    /// Resolves the ASN.1 enumeration item identifier at `enum_values[idx]`.
    #[inline]
    pub fn enum_name(&self, idx: usize) -> Option<&'a str> {
        let str_id = *self.enum_names.get(idx)?;
        self.get_str(str_id)
    }

    /// Resolves the ASN.1 Information Object Set name for `id`.
    #[inline]
    pub fn ioc_set_name(&self, id: IocSetId) -> Option<&'a str> {
        if !id.is_valid() {
            return None;
        }
        let str_id = *self.ioc_set_names.get(id.index())?;
        self.get_str(str_id)
    }

    /// Resolves the ASN.1 IOC key constant identifier at `ioc.types[slot]` (e.g. `id-MME-UE-S1AP-ID`).
    #[inline]
    pub fn ioc_key_name(&self, slot: usize) -> Option<&'a str> {
        let str_id = *self.ioc_key_names.get(slot)?;
        self.get_str(str_id)
    }
}

/// Owned heap-allocated counterpart to [`DebugMeta`] (available behind `feature = "alloc"`).
#[cfg(feature = "alloc")]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OwnedDebugMeta {
    /// Concatenated UTF-8 string pool.
    pub strings: String,
    /// Span table indexed by [`StrSpan`].
    pub str_spans: Vec<StrSpan>,
    /// Type names indexed by [`TypeId`].
    pub type_names: Vec<StrId>,
    /// Defining ASN.1 module names indexed by [`TypeId`].
    pub type_modules: Vec<StrId>,
    /// Member / alternative names indexed by [`MemberId`].
    pub member_names: Vec<StrId>,
    /// Enumeration identifier names indexed by `enum_values` slot index.
    pub enum_names: Vec<StrId>,
    /// Information Object Set names indexed by [`IocSetId`].
    pub ioc_set_names: Vec<StrId>,
    /// Optional ASN.1 IOC key constant identifier names parallel to `ioc.types`.
    pub ioc_key_names: Vec<StrId>,
}

#[cfg(feature = "alloc")]
impl OwnedDebugMeta {
    /// Appends `s` to the string pool and returns its [`StrId`].
    ///
    /// Returns [`StrId::INVALID`] only if the string pool or span table overflows `u32`.
    pub fn push_str(&mut self, s: &str) -> StrId {
        let Ok(offset) = u32::try_from(self.strings.len()) else {
            return StrId::INVALID;
        };
        let Ok(len) = u32::try_from(s.len()) else {
            return StrId::INVALID;
        };
        if offset.checked_add(len).is_none() {
            return StrId::INVALID;
        }
        let Ok(id_raw) = u32::try_from(self.str_spans.len()) else {
            return StrId::INVALID;
        };
        if id_raw == u32::MAX {
            return StrId::INVALID;
        }
        self.strings.push_str(s);
        self.str_spans.push(StrSpan { offset, len });
        StrId::new(id_raw)
    }

    /// Returns a borrowed zero-copy [`DebugMeta`] view over this owned metadata pool.
    #[inline]
    pub fn as_view(&self) -> DebugMeta<'_> {
        DebugMeta {
            strings: &self.strings,
            str_spans: &self.str_spans,
            type_names: &self.type_names,
            type_modules: &self.type_modules,
            member_names: &self.member_names,
            enum_names: &self.enum_names,
            ioc_set_names: &self.ioc_set_names,
            ioc_key_names: &self.ioc_key_names,
        }
    }
}

const _: () = {
    assert!(core::mem::size_of::<StrSpan>() == 8);
    assert!(core::mem::align_of::<StrSpan>() == 4);
};
