//! table-mode `#[repr(C)]` `offset_of!` shared APER table-driven codec engine (`AGENTS.md §3.2, §4.1`).
//!
//! Decodes and encodes cold / rare `#[repr(C)]` ASN.1 `SEQUENCE` and `SET` structs directly from
//! compact static layout descriptors (`StructLayout`, `FieldLayoutEntry`) paired with `vasn-ir`
//! `IrTables`, keeping cold paths out of L1 instruction cache with zero dynamic heap allocation.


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
    AperTableSchema, BitWindowRunDesc, BitWindowSlot, BitWindowSlotFlags, BitWindowSlotKind,
    ChoiceLayout, ChoiceLayoutFlags, ChoiceUnknownExtPayload, ChoiceUnknownExtRepr,
    CustomCodecEntry, CustomCodecMeta, CustomDecodeDispatchFn, CustomEncodeDispatchFn,
    ExtItemDesc, ExtItemFlags, FieldLayoutEntry, FieldOptionalKind, FieldStorageKind, IocKeyKind,
    IocTableFlags, IocTableLayout, NO_EXT_DESC, OpenTypeUnknownPayload, OpenTypeUnknownRepr,
    SeqOfTableDesc, SeqOfTableFlags, StructExtDesc, StructLayout,
};
pub use sequence::{
    decode_struct, decode_struct_into, decode_struct_into_trusted, decode_struct_trusted,
    encode_struct, encode_struct_from, encode_struct_from_trusted, encode_struct_trusted,
};
