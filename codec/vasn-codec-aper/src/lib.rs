//! `vasn-codec-aper`: Dedicated `#![no_std]` Aligned PER (ITU-T X.691 APER) runtime engine.
//!
//! Strictly isolated from UPER (`vasn-codec-uper`) and heap/tracing crates (`vasn-value`,
//! `vasn-tracer`) to keep APER hot paths branch-free and zero-allocation (see `AGENTS.md §1`, `§4`).
//!
//! Generated Rust codec code only needs `use vasn_codec_aper::*;` to access all APER primitives,
//! the table-mode `#[repr(C)]` `offset_of!` table engine, `BitReader`/`BitWriter`/`PaddedSlice`, and
//! `vasn_simd` runtime containers (`BumpArena`, `FixedVec`, `AsnOpt`, `BitSlice`,
//! `OpenTypeLenPredictor`, `CodecError`).

#![no_std]

#[cfg(test)]
extern crate alloc;

pub mod primitives;
pub mod table;

pub use primitives::*;
pub use table::*;
pub use vasn_simd::{
    AsnOpt, BitReader, BitSlice, BitWriter, BumpArena, CodecError, FixedVec, MAX_NESTING_DEPTH,
    OpenTypeLenPredictor, OptBitSlice, OptSlice, OptSmallBitString, OptSmallBitString8,
    OptSmallBitString16, OptSmallBitString32, OptSmallBitString64, OptStr, OptUnitFlag,
    PaddedSlice, SmallBitStorage, SmallBitString, SmallBitString8, SmallBitString16,
    SmallBitString32, SmallBitString64, ZeroUnitEnum, pack_flag_run_4, pack_flag_run_6,
    pack_flag_run_8, unpack_flag_run_4, unpack_flag_run_6, unpack_flag_run_8,
};

/// Active compile-time SIMD backend compiled into the APER codec runtime.
pub const APER_SIMD_BACKEND: &str = vasn_simd::ACTIVE_BACKEND;

/// `vasn-ir` schema version supported by this APER runtime.
pub const APER_IR_SCHEMA_VERSION: u32 = vasn_ir::IR_SCHEMA_VERSION;

#[cfg(test)]
mod tests;
