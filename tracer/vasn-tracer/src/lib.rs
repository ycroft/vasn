//! `vasn-tracer`: In-memory ASN.1 compilation, bit-provenance tracing codec, and serializers.
//!
//! Operates strictly outside the production `vasn-codec-*` hot paths by driving an independent
//! tracing decoder/encoder over [`vasn_ir`] tables compiled by [`vasn_compiler`] and emitting
//! provenance-rich [`vasn_value`] trees (see `AGENTS.md §5`).

pub mod bits;
pub mod common;
pub mod decode_aper;
pub mod decode_uper;
pub mod diagnostic;
pub mod encode_aper;
pub mod encode_uper;
pub mod error;
pub mod format;
pub mod session;

pub use bits::{bytes_to_upper_hex, parse_hex_string};
pub use diagnostic::{
    DecodeDiagnostic, DecodeErrorKind, DecodeMode, DecodeOptions, DecodeReport, DecodeStatus,
    DiagnosticFrame, DiagnosticSeverity,
};
pub use error::TracerError;
pub use session::{EncodingRule, OutputFormat, TracerSession};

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
