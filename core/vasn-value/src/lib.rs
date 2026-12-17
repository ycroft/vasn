//! `vasn-value`: `#![no_std]` + `alloc` flat arena `ValueTree` with full `BitSpan` provenance.
//!
//! Intentionally separated from [`vasn_ir`] so production `#![no_std]` codecs never pull in
//! heap allocation or tracing metadata via Cargo feature unification (see `AGENTS.md §2`, `§5`).

#![no_std]

extern crate alloc;

/// Re-exported `vasn-ir` schema version associated with value provenance nodes.
pub const VALUE_IR_SCHEMA_VERSION: u32 = vasn_ir::IR_SCHEMA_VERSION;

#[cfg(test)]
mod tests {
    use alloc::vec;
    use super::VALUE_IR_SCHEMA_VERSION;

    #[test]
    fn value_crate_supports_no_std_alloc_and_links_ir() {
        let versions = vec![VALUE_IR_SCHEMA_VERSION, vasn_ir::IR_SCHEMA_VERSION];
        assert_eq!(versions, [1, 1]);
    }
}
