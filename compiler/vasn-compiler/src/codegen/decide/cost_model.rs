//! Centralized heuristic thresholds & cost model (`CostModel`) for Phase 2 (`decide/`).
//!
//! Collects every optimization gate and inlining threshold that previously lived as scattered
//! magic numbers across `opt/`, `schedule.rs`, `rust_aper/seq.rs`, `rust_uper/seq.rs`,
//! `rust_uper/choice.rs`, and `emit_shared.rs`.
//!
//! Future extension: fields are structured so `.vasn-profile` directives and `benches/evolve.py`
//! can override individual thresholds without editing compiler source code.

/// Centralized heuristic thresholds driving Phase 2 optimization gating, hot-path propagation,
/// UPER SROA analysis, and function inlining attributes.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct CostModel {
    /// Maximum root member count for cold automatic unrolling (`FixedBitWindow` / `SparsePreamble`)
    /// unless bit-window coverage meets [`Self::min_bit_window_coverage_ratio`]. Default: `24`.
    pub max_cold_unroll_root_fields: usize,
    /// Minimum saved bit-reads (`fused_leaf_fields - run_count`) for cold `FixedBitWindow`
    /// auto-unrolling (or meet [`Self::min_bit_window_coverage_ratio`]). Default: `2`.
    pub min_bit_window_saved_reads: usize,
    /// Minimum top-level root-field coverage fraction `(num, den)` (`fused_top * den >= root * num`)
    /// for cold `FixedBitWindow` auto-unrolling. Default: `(1, 3)`.
    pub min_bit_window_coverage_ratio: (usize, usize),
    /// Minimum contiguous root `OPTIONAL`/`DEFAULT` member run length for `SparsePreamble`.
    /// Default: `8`.
    pub min_sparse_preamble_run: usize,
    /// Maximum `OpenType` IOC set size through which `--hot` BFS propagates automatically.
    /// Default: `16`.
    pub max_hot_ioc_propagation_entries: usize,
    /// Maximum root field count for `HOT` non-recursive, zero-extension `SEQUENCE`/`SET`
    /// `#[inline(always)]` promotion (also caps `is_pure_leaf_uper_seq` and SROA structs).
    /// Default: `8`.
    pub max_inline_always_seq_fields: usize,
    /// Maximum root alternative count for `HOT` non-recursive, zero-extension `CHOICE`
    /// `#[inline(always)]` promotion. Default: `4`.
    pub max_inline_always_choice_arms: usize,
    /// Maximum nesting depth for cross-layer `FixedBitWindow` / `TableBitWindow` flattening.
    /// Default: `4`.
    pub max_cross_layer_fuse_depth: usize,
    /// Maximum recursion depth when checking UPER pure-register SROA bitwriter eligibility.
    /// Default: `8`.
    pub max_sroa_analysis_depth: usize,
    /// Maximum single-field wrapper `SEQUENCE` nesting depth for UPER SROA `encode_pdu` delegation.
    /// Default: `4`.
    pub max_sroa_wrapper_depth: usize,
    /// Maximum root field count for automatic P4 `SEQUENCE OF` / `FlatSingleIeList` loop-body
    /// struct unrolling (`0` disables P4 loop-body auto-unrolling; total fields including
    /// extensions are capped at `2 * max_auto_seq_of_elem_fields`). Default: `12`.
    pub max_auto_seq_of_elem_fields: usize,
    /// Maximum inline child `SEQUENCE`/`SET` propagation depth inside a P4 loop-body struct
    /// (`0` promotes only the direct list element). Default: `2`.
    pub max_auto_seq_of_child_depth: usize,
    /// Maximum root/ext arm count for P5/P6 automatic `CHOICE` unrolling (`0` disables `CHOICE`
    /// and root-envelope auto-unrolling). Default: `16`.
    pub max_auto_choice_arms: usize,
    /// Maximum envelope BFS depth from exported PDU roots (`CHOICE` or 1–2 field wrapper
    /// `SEQUENCE`) for P6 root-envelope auto-unrolling (`0` disables P6). Default: `6`.
    pub max_auto_root_envelope_depth: usize,
    /// Maximum root field count for compact `SEQUENCE`/`SET` structs promoted along a P6 root
    /// envelope or as direct inline root arms of a P5 unrolled `CHOICE`. Default: `12`.
    pub max_auto_root_struct_fields: usize,
    /// Maximum body-struct hop depth once P6 root-envelope BFS leaves the `CHOICE`/wrapper layer.
    /// Default: `2`.
    pub max_auto_root_body_hops: usize,
    /// Minimum floor for total fields (root + outlined `#[cold]` extensions) allowed on a P6
    /// root-envelope body struct (`effective_cap = max(2 * max_auto_root_struct_fields, this)`).
    /// Default: `32`.
    pub max_auto_root_body_total_fields: usize,
    /// Maximum root fields for a zero-extension inline `CHOICE` root-arm `SEQUENCE` promoted via
    /// P5 (capped by [`Self::max_auto_root_struct_fields`]). Default: `6`.
    pub max_auto_choice_arm_zero_ext_fields: usize,
    /// Maximum root arms for small `CHOICE`s directly referenced inside an APER `FlatIeContainer`
    /// (capped by [`Self::max_auto_choice_arms`]). Default: `8`.
    pub max_auto_flat_container_choice_arms: usize,
    /// Maximum root fields for an `AUTO` (non-`HOT`) `SEQUENCE`/`SET` before forcing
    /// `#[inline(never)]` to avoid code-size duplication across call sites. Default: `12`.
    pub max_auto_inline_seq_fields: usize,
    /// Maximum non-unit-enum root fields for a non-SIMD `AUTO` `SEQUENCE`/`SET` before forcing
    /// `#[inline(never)]`. Default: `4`.
    pub max_auto_inline_non_unit_fields: usize,
    /// Maximum root arms for an `AUTO` (non-`HOT`) `CHOICE` before forcing `#[inline(never)]`.
    /// Default: `2`.
    pub max_auto_inline_choice_arms: usize,
}

impl Default for CostModel {
    #[inline]
    fn default() -> Self {
        Self {
            max_cold_unroll_root_fields: 24,
            min_bit_window_saved_reads: 2,
            min_bit_window_coverage_ratio: (1, 3),
            min_sparse_preamble_run: 8,
            max_hot_ioc_propagation_entries: 16,
            max_inline_always_seq_fields: 8,
            max_inline_always_choice_arms: 4,
            max_cross_layer_fuse_depth: 4,
            max_sroa_analysis_depth: 8,
            max_sroa_wrapper_depth: 4,
            max_auto_seq_of_elem_fields: 12,
            max_auto_seq_of_child_depth: 2,
            max_auto_choice_arms: 16,
            max_auto_root_envelope_depth: 6,
            max_auto_root_struct_fields: 12,
            max_auto_root_body_hops: 2,
            max_auto_root_body_total_fields: 32,
            max_auto_choice_arm_zero_ext_fields: 6,
            max_auto_flat_container_choice_arms: 8,
            max_auto_inline_seq_fields: 12,
            max_auto_inline_non_unit_fields: 4,
            max_auto_inline_choice_arms: 2,
        }
    }
}

impl CostModel {
    /// Validates all 22 heuristic thresholds against their allowed compiler bounds.
    ///
    /// Called both by `.vasn-profile` / CLI `--cost` parsing and unconditionally at the start of
    /// Phase 2 (`decide_codegen`) so invalid API-constructed cost models cannot trigger division
    /// by zero or disable `BatchStruct` / single-layer bit-window analysis.
    pub fn validate(&self) -> Result<(), String> {
        check_usize_range(
            "max_cold_unroll_root_fields",
            self.max_cold_unroll_root_fields,
            0,
            1024,
        )?;
        check_usize_range(
            "min_bit_window_saved_reads",
            self.min_bit_window_saved_reads,
            1,
            64,
        )?;
        let (num, den) = self.min_bit_window_coverage_ratio;
        if !(1..=1000).contains(&den) || num > den {
            return Err(format!(
                "invalid `cost.min_bit_window_coverage_ratio` `{num}/{den}` (expected `<num>/<den>` with `1 <= den <= 1000` and `0 <= num <= den`)"
            ));
        }
        check_usize_range("min_sparse_preamble_run", self.min_sparse_preamble_run, 2, 256)?;
        check_usize_range(
            "max_hot_ioc_propagation_entries",
            self.max_hot_ioc_propagation_entries,
            0,
            1024,
        )?;
        check_usize_range(
            "max_inline_always_seq_fields",
            self.max_inline_always_seq_fields,
            0,
            256,
        )?;
        check_usize_range(
            "max_inline_always_choice_arms",
            self.max_inline_always_choice_arms,
            0,
            256,
        )?;
        check_usize_range(
            "max_cross_layer_fuse_depth",
            self.max_cross_layer_fuse_depth,
            1,
            8,
        )?;
        check_usize_range(
            "max_sroa_analysis_depth",
            self.max_sroa_analysis_depth,
            0,
            16,
        )?;
        check_usize_range("max_sroa_wrapper_depth", self.max_sroa_wrapper_depth, 0, 16)?;
        check_usize_range(
            "max_auto_seq_of_elem_fields",
            self.max_auto_seq_of_elem_fields,
            0,
            64,
        )?;
        check_usize_range(
            "max_auto_seq_of_child_depth",
            self.max_auto_seq_of_child_depth,
            0,
            4,
        )?;
        check_usize_range("max_auto_choice_arms", self.max_auto_choice_arms, 0, 64)?;
        check_usize_range(
            "max_auto_root_envelope_depth",
            self.max_auto_root_envelope_depth,
            0,
            12,
        )?;
        check_usize_range(
            "max_auto_root_struct_fields",
            self.max_auto_root_struct_fields,
            0,
            64,
        )?;
        check_usize_range(
            "max_auto_root_body_hops",
            self.max_auto_root_body_hops,
            0,
            8,
        )?;
        check_usize_range(
            "max_auto_root_body_total_fields",
            self.max_auto_root_body_total_fields,
            0,
            256,
        )?;
        check_usize_range(
            "max_auto_choice_arm_zero_ext_fields",
            self.max_auto_choice_arm_zero_ext_fields,
            0,
            64,
        )?;
        check_usize_range(
            "max_auto_flat_container_choice_arms",
            self.max_auto_flat_container_choice_arms,
            0,
            64,
        )?;
        check_usize_range(
            "max_auto_inline_seq_fields",
            self.max_auto_inline_seq_fields,
            0,
            64,
        )?;
        check_usize_range(
            "max_auto_inline_non_unit_fields",
            self.max_auto_inline_non_unit_fields,
            0,
            64,
        )?;
        check_usize_range(
            "max_auto_inline_choice_arms",
            self.max_auto_inline_choice_arms,
            0,
            64,
        )?;
        Ok(())
    }

    /// Parses and applies a single `cost.<field> = <value>` override onto `self`.
    ///
    /// Accepts bare field names (e.g. `"max_cold_unroll_root_fields"`); callers handling prefixed
    /// directives should strip the leading `"cost."` first.
    pub fn set_field(&mut self, field: &str, raw_val: &str) -> Result<(), String> {
        let val = raw_val.trim();
        let mut next = *self;
        match field {
            "max_cold_unroll_root_fields" => {
                next.max_cold_unroll_root_fields = parse_cost_usize(field, val)?;
            }
            "min_bit_window_saved_reads" => {
                next.min_bit_window_saved_reads = parse_cost_usize(field, val)?;
            }
            "min_bit_window_coverage_ratio" => {
                let Some((raw_num, raw_den)) = val.split_once('/') else {
                    return Err(format!(
                        "invalid `cost.min_bit_window_coverage_ratio` `{val}` (expected `<num>/<den>`, e.g. `1/3`)"
                    ));
                };
                let num = raw_num.trim().parse::<usize>().map_err(|_| {
                    format!(
                        "invalid `cost.min_bit_window_coverage_ratio` numerator `{raw_num}` (expected unsigned integer)"
                    )
                })?;
                let den = raw_den.trim().parse::<usize>().map_err(|_| {
                    format!(
                        "invalid `cost.min_bit_window_coverage_ratio` denominator `{raw_den}` (expected unsigned integer)"
                    )
                })?;
                next.min_bit_window_coverage_ratio = (num, den);
            }
            "min_sparse_preamble_run" => {
                next.min_sparse_preamble_run = parse_cost_usize(field, val)?;
            }
            "max_hot_ioc_propagation_entries" => {
                next.max_hot_ioc_propagation_entries = parse_cost_usize(field, val)?;
            }
            "max_inline_always_seq_fields" => {
                next.max_inline_always_seq_fields = parse_cost_usize(field, val)?;
            }
            "max_inline_always_choice_arms" => {
                next.max_inline_always_choice_arms = parse_cost_usize(field, val)?;
            }
            "max_cross_layer_fuse_depth" => {
                next.max_cross_layer_fuse_depth = parse_cost_usize(field, val)?;
            }
            "max_sroa_analysis_depth" => {
                next.max_sroa_analysis_depth = parse_cost_usize(field, val)?;
            }
            "max_sroa_wrapper_depth" => {
                next.max_sroa_wrapper_depth = parse_cost_usize(field, val)?;
            }
            "max_auto_seq_of_elem_fields" => {
                next.max_auto_seq_of_elem_fields = parse_cost_usize(field, val)?;
            }
            "max_auto_seq_of_child_depth" => {
                next.max_auto_seq_of_child_depth = parse_cost_usize(field, val)?;
            }
            "max_auto_choice_arms" => {
                next.max_auto_choice_arms = parse_cost_usize(field, val)?;
            }
            "max_auto_root_envelope_depth" => {
                next.max_auto_root_envelope_depth = parse_cost_usize(field, val)?;
            }
            "max_auto_root_struct_fields" => {
                next.max_auto_root_struct_fields = parse_cost_usize(field, val)?;
            }
            "max_auto_root_body_hops" => {
                next.max_auto_root_body_hops = parse_cost_usize(field, val)?;
            }
            "max_auto_root_body_total_fields" => {
                next.max_auto_root_body_total_fields = parse_cost_usize(field, val)?;
            }
            "max_auto_choice_arm_zero_ext_fields" => {
                next.max_auto_choice_arm_zero_ext_fields = parse_cost_usize(field, val)?;
            }
            "max_auto_flat_container_choice_arms" => {
                next.max_auto_flat_container_choice_arms = parse_cost_usize(field, val)?;
            }
            "max_auto_inline_seq_fields" => {
                next.max_auto_inline_seq_fields = parse_cost_usize(field, val)?;
            }
            "max_auto_inline_non_unit_fields" => {
                next.max_auto_inline_non_unit_fields = parse_cost_usize(field, val)?;
            }
            "max_auto_inline_choice_arms" => {
                next.max_auto_inline_choice_arms = parse_cost_usize(field, val)?;
            }
            other => {
                return Err(format!(
                    "unknown `cost.*` field `{other}` (expected max_cold_unroll_root_fields, min_bit_window_saved_reads, min_bit_window_coverage_ratio, min_sparse_preamble_run, max_hot_ioc_propagation_entries, max_inline_always_seq_fields, max_inline_always_choice_arms, max_cross_layer_fuse_depth, max_sroa_analysis_depth, max_sroa_wrapper_depth, max_auto_seq_of_elem_fields, max_auto_seq_of_child_depth, max_auto_choice_arms, max_auto_root_envelope_depth, max_auto_root_struct_fields, max_auto_root_body_hops, max_auto_root_body_total_fields, max_auto_choice_arm_zero_ext_fields, max_auto_flat_container_choice_arms, max_auto_inline_seq_fields, max_auto_inline_non_unit_fields, or max_auto_inline_choice_arms)"
                ));
            }
        }
        next.validate()?;
        *self = next;
        Ok(())
    }

    /// Evaluates the Plan 2+ cold gain gate for a `FixedBitWindow` candidate.
    #[inline]
    pub const fn passes_bit_window_cold_gate(
        &self,
        saved_reads: usize,
        fused_top_fields: usize,
        root_cnt: usize,
    ) -> bool {
        let (num, den) = self.min_bit_window_coverage_ratio;
        let meets_coverage = fused_top_fields * den >= root_cnt * num;
        (saved_reads >= self.min_bit_window_saved_reads || meets_coverage)
            && (root_cnt <= self.max_cold_unroll_root_fields || meets_coverage)
    }

    /// Evaluates the cold gain gate for a `SparsePreamble` candidate.
    #[inline]
    pub const fn passes_sparse_preamble_cold_gate(&self, root_cnt: usize) -> bool {
        root_cnt <= self.max_cold_unroll_root_fields
    }
}

fn parse_cost_usize(field: &str, raw: &str) -> Result<usize, String> {
    raw.parse::<usize>()
        .map_err(|_| format!("invalid `cost.{field}` integer `{raw}`"))
}

fn check_usize_range(field: &str, val: usize, min: usize, max: usize) -> Result<(), String> {
    if val < min || val > max {
        Err(format!(
            "`cost.{field}` must be in {min}..={max} (got {val})"
        ))
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::CostModel;

    #[test]
    fn cost_model_default_validates_and_parses_all_fields() {
        let mut c = CostModel::default();
        assert!(c.validate().is_ok());

        for (k, v) in [
            ("max_cold_unroll_root_fields", "32"),
            ("min_bit_window_saved_reads", "1"),
            ("min_bit_window_coverage_ratio", "1/4"),
            ("min_sparse_preamble_run", "6"),
            ("max_hot_ioc_propagation_entries", "24"),
            ("max_inline_always_seq_fields", "12"),
            ("max_inline_always_choice_arms", "6"),
            ("max_cross_layer_fuse_depth", "3"),
            ("max_sroa_analysis_depth", "10"),
            ("max_sroa_wrapper_depth", "5"),
            ("max_auto_seq_of_elem_fields", "10"),
            ("max_auto_seq_of_child_depth", "3"),
            ("max_auto_choice_arms", "8"),
            ("max_auto_root_envelope_depth", "5"),
            ("max_auto_root_struct_fields", "10"),
            ("max_auto_root_body_hops", "3"),
            ("max_auto_root_body_total_fields", "40"),
            ("max_auto_choice_arm_zero_ext_fields", "8"),
            ("max_auto_flat_container_choice_arms", "6"),
            ("max_auto_inline_seq_fields", "10"),
            ("max_auto_inline_non_unit_fields", "6"),
            ("max_auto_inline_choice_arms", "4"),
        ] {
            c.set_field(k, v).unwrap_or_else(|e| panic!("{k}={v}: {e}"));
        }
        assert_eq!(c.max_cold_unroll_root_fields, 32);
        assert_eq!(c.min_bit_window_saved_reads, 1);
        assert_eq!(c.min_bit_window_coverage_ratio, (1, 4));
        assert_eq!(c.min_sparse_preamble_run, 6);
        assert_eq!(c.max_hot_ioc_propagation_entries, 24);
        assert_eq!(c.max_inline_always_seq_fields, 12);
        assert_eq!(c.max_inline_always_choice_arms, 6);
        assert_eq!(c.max_cross_layer_fuse_depth, 3);
        assert_eq!(c.max_sroa_analysis_depth, 10);
        assert_eq!(c.max_sroa_wrapper_depth, 5);
        assert_eq!(c.max_auto_seq_of_elem_fields, 10);
        assert_eq!(c.max_auto_seq_of_child_depth, 3);
        assert_eq!(c.max_auto_choice_arms, 8);
        assert_eq!(c.max_auto_root_envelope_depth, 5);
        assert_eq!(c.max_auto_root_struct_fields, 10);
        assert_eq!(c.max_auto_root_body_hops, 3);
        assert_eq!(c.max_auto_root_body_total_fields, 40);
        assert_eq!(c.max_auto_choice_arm_zero_ext_fields, 8);
        assert_eq!(c.max_auto_flat_container_choice_arms, 6);
        assert_eq!(c.max_auto_inline_seq_fields, 10);
        assert_eq!(c.max_auto_inline_non_unit_fields, 6);
        assert_eq!(c.max_auto_inline_choice_arms, 4);
    }

    #[test]
    fn cost_model_rejects_out_of_bounds_and_invalid_ratios() {
        let mut c = CostModel::default();
        assert!(c.set_field("max_cold_unroll_root_fields", "1025").is_err());
        assert!(c.set_field("min_bit_window_saved_reads", "0").is_err());
        assert!(c.set_field("min_bit_window_coverage_ratio", "1/0").is_err());
        assert!(c.set_field("min_bit_window_coverage_ratio", "5/3").is_err());
        assert!(c.set_field("min_bit_window_coverage_ratio", "0.33").is_err());
        assert!(c.set_field("min_sparse_preamble_run", "1").is_err());
        assert!(c.set_field("max_cross_layer_fuse_depth", "0").is_err());
        assert!(c.set_field("max_cross_layer_fuse_depth", "9").is_err());
        assert!(c.set_field("max_sroa_analysis_depth", "17").is_err());
        assert!(c.set_field("max_auto_seq_of_elem_fields", "65").is_err());
        assert!(c.set_field("max_auto_seq_of_child_depth", "5").is_err());
        assert!(c.set_field("max_auto_choice_arms", "65").is_err());
        assert!(c.set_field("max_auto_root_envelope_depth", "13").is_err());
        assert!(c.set_field("max_auto_root_struct_fields", "65").is_err());
        assert!(c.set_field("max_auto_root_body_hops", "9").is_err());
        assert!(c.set_field("max_auto_root_body_total_fields", "257").is_err());
        assert!(c.set_field("max_auto_choice_arm_zero_ext_fields", "65").is_err());
        assert!(c.set_field("max_auto_flat_container_choice_arms", "65").is_err());
        assert!(c.set_field("max_auto_inline_seq_fields", "65").is_err());
        assert!(c.set_field("max_auto_inline_non_unit_fields", "65").is_err());
        assert!(c.set_field("max_auto_inline_choice_arms", "65").is_err());
        assert!(c.set_field("unknown_knob", "1").is_err());
        assert_eq!(c, CostModel::default());
    }
}

