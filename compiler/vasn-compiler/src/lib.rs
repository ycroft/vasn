//! `vasn-compiler`: Zero-dependency ASN.1 (ITU-T X.680–X.683) compiler library.
//!
//! Compiles ASN.1 modules into in-memory [`vasn_ir`] tables (for `vasn-tracer` and
//! `vasn-desktop`) as well as ahead-of-time hybrid APER/UPER Rust/C code (see `AGENTS.md §3`).

/// Target `vasn-ir` schema version emitted by this compiler.
pub const TARGET_IR_SCHEMA_VERSION: u32 = vasn_ir::IR_SCHEMA_VERSION;

/// Parser engine backing the compiler frontend.
pub const FRONTEND_PARSER_ENGINE: &str = vasn_peg::ENGINE_NAME;

#[cfg(test)]
mod tests {
    use super::{FRONTEND_PARSER_ENGINE, TARGET_IR_SCHEMA_VERSION};

    #[test]
    fn compiler_links_ir_and_peg() {
        assert_eq!(TARGET_IR_SCHEMA_VERSION, vasn_ir::IR_SCHEMA_VERSION);
        assert_eq!(FRONTEND_PARSER_ENGINE, vasn_peg::ENGINE_NAME);
    }
}
