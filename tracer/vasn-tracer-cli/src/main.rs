//! `vasn-tracer-cli`: Command-line driver for [`vasn_tracer`].

/// Returns the formatted CLI banner string referencing the linked tracer metadata.
fn banner() -> String {
    format!(
        "vasn-tracer-cli (ir={}, consistent={})",
        vasn_tracer::TRACER_IR_SCHEMA_VERSION,
        vasn_tracer::ir_schema_consistent(),
    )
}

fn main() {
    println!("{}", banner());
}

#[cfg(test)]
mod tests {
    use super::banner;

    #[test]
    fn banner_reports_tracer_wiring() {
        assert_eq!(banner(), "vasn-tracer-cli (ir=1, consistent=true)");
    }
}
