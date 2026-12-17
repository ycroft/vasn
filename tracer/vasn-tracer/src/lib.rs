//! `vasn-tracer`: In-memory ASN.1 compilation, bit-provenance tracing codec, and serializers.
//!
//! Operates strictly outside the production `vasn-codec-*` hot paths by driving an independent
//! tracing decoder/encoder over [`vasn_ir`] tables compiled by [`vasn_compiler`] and emitting
//! provenance-rich [`vasn_value`] trees (see `AGENTS.md §5`).

/// Verified `vasn-ir` schema version shared across IR, value provenance, and compiler.
pub const TRACER_IR_SCHEMA_VERSION: u32 = vasn_ir::IR_SCHEMA_VERSION;

/// Returns `true` when `vasn-ir`, `vasn-value`, and `vasn-compiler` agree on IR schema version.
pub const fn ir_schema_consistent() -> bool {
    vasn_ir::IR_SCHEMA_VERSION == vasn_value::VALUE_IR_SCHEMA_VERSION
        && vasn_ir::IR_SCHEMA_VERSION == vasn_compiler::TARGET_IR_SCHEMA_VERSION
}

#[cfg(test)]
mod tests {
    use super::{TRACER_IR_SCHEMA_VERSION, ir_schema_consistent};

    #[test]
    fn tracer_links_ir_value_and_compiler_consistently() {
        assert!(ir_schema_consistent());
        assert_eq!(TRACER_IR_SCHEMA_VERSION, 1);
    }
}
