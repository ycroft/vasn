//! `vasn-peg`: Zero-dependency custom LL(1) + cut/bounded-backtracking PEG parser engine.
//!
//! Designed specifically for ITU-T X.680–X.683 grammars and runtime compilation of X.681
//! `WITH SYNTAX` clauses without third-party parser generators (see `AGENTS.md §3.1`, `§7`).

/// Identifier of the custom `vasn-peg` engine.
pub const ENGINE_NAME: &str = "vasn-peg";

#[cfg(test)]
mod tests {
    use super::ENGINE_NAME;

    #[test]
    fn engine_name_is_defined() {
        assert_eq!(ENGINE_NAME, "vasn-peg");
    }
}
