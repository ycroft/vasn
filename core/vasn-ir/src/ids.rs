//! Strongly-typed `#[repr(transparent)]` index wrappers for `vasn-ir` tables.
//!
//! Every identifier wraps a `u32` index into its corresponding flat table slice, using
//! `u32::MAX` (`INVALID`) as the sentinel for absent / unresolved references.

use core::fmt;

macro_rules! define_ir_id {
    (
        $(#[$meta:meta])*
        $name:ident
    ) => {
        $(#[$meta])*
        #[repr(transparent)]
        #[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $name(pub u32);

        impl $name {
            /// Sentinel value representing an absent or unresolved identifier.
            pub const INVALID: Self = Self(u32::MAX);

            /// Creates a new identifier from a raw `u32` table index.
            #[inline]
            pub const fn new(raw: u32) -> Self {
                Self(raw)
            }

            /// Returns `true` if this identifier is not [`Self::INVALID`].
            #[inline]
            pub const fn is_valid(self) -> bool {
                self.0 != u32::MAX
            }

            /// Returns the raw `u32` index value.
            #[inline]
            pub const fn as_u32(self) -> u32 {
                self.0
            }

            /// Returns the index widened to `usize` for slice indexing.
            #[inline]
            pub const fn index(self) -> usize {
                self.0 as usize
            }
        }

        impl Default for $name {
            #[inline]
            fn default() -> Self {
                Self::INVALID
            }
        }

        impl From<u32> for $name {
            #[inline]
            fn from(raw: u32) -> Self {
                Self(raw)
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                if self.is_valid() {
                    write!(f, "{}({})", stringify!($name), self.0)
                } else {
                    write!(f, "{}(INVALID)", stringify!($name))
                }
            }
        }
    };
}

define_ir_id!(
    /// Index into `aper_types` and `uper_types` in [`crate::IrTables`].
    TypeId
);

define_ir_id!(
    /// Index into `members` in [`crate::IrTables`].
    MemberId
);

define_ir_id!(
    /// Index into `ioc.sets` in [`crate::IrTables`].
    IocSetId
);

define_ir_id!(
    /// Index into `ext_groups` in [`crate::IrTables`].
    ExtGroupId
);

define_ir_id!(
    /// Identifier for an ASN.1 module in compiled schema metadata.
    ModuleId
);

define_ir_id!(
    /// Index into `str_spans` in [`crate::DebugMeta`].
    StrId
);

define_ir_id!(
    /// Index into `wide_ranges` in [`crate::IrTables`].
    WideRangeId
);

define_ir_id!(
    /// Index into `alphabets` in [`crate::IrTables`].
    AlphabetId
);

const _: () = {
    assert!(core::mem::size_of::<TypeId>() == 4);
    assert!(core::mem::size_of::<MemberId>() == 4);
    assert!(core::mem::size_of::<IocSetId>() == 4);
    assert!(core::mem::size_of::<ExtGroupId>() == 4);
    assert!(core::mem::size_of::<ModuleId>() == 4);
    assert!(core::mem::size_of::<StrId>() == 4);
    assert!(core::mem::size_of::<WideRangeId>() == 4);
    assert!(core::mem::size_of::<AlphabetId>() == 4);
};
