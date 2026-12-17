//! `vasn-ir`: Zero-dependency, `#![no_std]` static intermediate representation for `vasn`.
//!
//! Defines the shared, cache-friendly `#[repr(C)]` type/member tables, constraint metadata,
//! and Information Object Class (IOC) dispatch structures consumed by `vasn-codec-aper`,
//! `vasn-codec-uper`, `vasn-compiler`, and `vasn-tracer` (see `AGENTS.md §2`).

#![no_std]

/// Semantic version of the `vasn-ir` binary table layout.
pub const IR_SCHEMA_VERSION: u32 = 1;

#[cfg(test)]
mod tests {
    use super::IR_SCHEMA_VERSION;

    #[test]
    fn ir_schema_version_is_nonzero() {
        assert_eq!(IR_SCHEMA_VERSION, 1);
    }
}
