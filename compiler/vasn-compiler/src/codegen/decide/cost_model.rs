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
        }
    }
}

impl CostModel {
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
