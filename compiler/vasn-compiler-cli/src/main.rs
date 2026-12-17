//! `vasn-compiler-cli`: Command-line driver for [`vasn_compiler`].

/// Returns the formatted CLI banner string referencing the linked compiler metadata.
fn banner() -> String {
    format!(
        "vasn-compiler-cli (ir={}, parser={})",
        vasn_compiler::TARGET_IR_SCHEMA_VERSION,
        vasn_compiler::FRONTEND_PARSER_ENGINE,
    )
}

fn main() {
    println!("{}", banner());
}

#[cfg(test)]
mod tests {
    use super::banner;

    #[test]
    fn banner_reports_compiler_wiring() {
        assert_eq!(banner(), "vasn-compiler-cli (ir=1, parser=vasn-peg)");
    }
}
