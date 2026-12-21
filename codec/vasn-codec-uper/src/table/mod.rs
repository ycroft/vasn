//! Independent UPER table-mode `#[repr(C)]` `offset_of!` shared table engine.
//!
//! Executes cold/rare UPER `SEQUENCE` structs directly from compact 16-byte static layout tables
//! ([`StructLayout`] + [`FieldLayoutEntry`]) paired with [`vasn_ir::IrTables`] — eliminating
//! per-type generated codec functions on cold paths while preserving 100% zero-allocation
//! `#![no_std]` execution (`AGENTS.md §3.2`, `§4.1`).
//!
//! Strictly UPER-only: contains ZERO APER octet-alignment branches.


mod choice;
mod extensions;
mod fields_fast;
mod fields_ir;
mod ioc;
mod micro_ops;
mod schema;
mod sequence;

pub use choice::{
    decode_choice, decode_choice_into, decode_choice_into_trusted, decode_choice_trusted,
    encode_choice, encode_choice_from, encode_choice_from_trusted, encode_choice_trusted,
};
pub use schema::{
    BatchIntDesc, BatchIntElemKind, BatchIntFlags, BitWindowRunDesc, BitWindowSlot,
    BitWindowSlotFlags, BitWindowSlotKind, ChoiceLayout, ChoiceLayoutFlags,
    ChoiceUnknownExtPayload, ChoiceUnknownExtRepr, CustomCodecEntry, CustomCodecMeta,
    CustomDecodeDispatchFn, CustomDecodeFn, CustomEncodeDispatchFn, CustomEncodeFn, ExtItemDesc,
    ExtItemFlags, FieldLayoutEntry, FieldLayoutFlags, FieldStorageKind, IocKeyKind,
    IocTableFlags, IocTableLayout, NO_EXT_DESC, OpenTypeUnknownPayload, OpenTypeUnknownRepr,
    SeqOfTableDesc, SeqOfTableFlags, StructExtDesc, StructLayout, StructLayoutFlags,
    UperTableSchema, custom_read_ref, custom_write,
};
pub use sequence::{
    decode_struct, decode_struct_into, decode_struct_into_trusted, decode_struct_trusted,
    encode_struct, encode_struct_from, encode_struct_from_trusted, encode_struct_trusted,
};
