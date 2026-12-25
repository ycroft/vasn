//! `vasn-codec-uper`: Dedicated `#![no_std]` Unaligned PER (ITU-T X.691 UPER) runtime engine.
//!
//! Strictly isolated from APER (`vasn-codec-aper`) and heap/tracing crates (`vasn-value`,
//! `vasn-tracer`) to keep UPER hot paths branch-free and zero-allocation (see `AGENTS.md §1`, `§4`).
//!
//! Generated Rust codecs only need `use vasn_codec_uper::*;` to access all UPER primitives,
//! the table-mode `#[repr(C)]` `offset_of!` table engine, `BitReader`/`BitWriter`/`PaddedSlice`,
//! and runtime containers (`BumpArena`, `FixedVec`, `AsnOpt`, `BitSlice`, `OpenTypeLenPredictor`,
//! `CodecError`).

#![no_std]

#[cfg(test)]
extern crate alloc;

pub mod primitives;
pub mod table;

/// Active compile-time SIMD backend compiled into the UPER codec runtime.
pub const UPER_SIMD_BACKEND: &str = vasn_simd::ACTIVE_BACKEND;

/// `vasn-ir` schema version supported by this UPER runtime.
pub const UPER_IR_SCHEMA_VERSION: u32 = vasn_ir::IR_SCHEMA_VERSION;

pub use primitives::*;
pub use table::*;
pub use vasn_ir::{IocLookupResult, IocSetId, IocTables, IrTables, TypeId};
pub use vasn_simd::{
    AsnOpt, BitReader, BitSlice, BitWriter, BumpArena, CodecError, FixedVec, MAX_NESTING_DEPTH,
    OpenTypeLenPredictor, OptBitSlice, OptSlice, OptSmallBitString, OptSmallBitString8,
    OptSmallBitString16, OptSmallBitString32, OptSmallBitString64, OptStr, OptUnitFlag,
    PaddedSlice, SmallBitStorage, SmallBitString, SmallBitString8, SmallBitString16,
    SmallBitString32, SmallBitString64, ZeroUnitEnum, pack_flag_run_4, pack_flag_run_6,
    pack_flag_run_8, unpack_flag_run_4, unpack_flag_run_6, unpack_flag_run_8,
};

#[cfg(test)]
mod tests;
