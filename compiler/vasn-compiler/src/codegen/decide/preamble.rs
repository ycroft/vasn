//! Sparse preamble bitmap scan (`SparsePreamble`) and `SEQUENCE`/`CHOICE` header bit-fusion
//! recognizers over Phase 1 [`crate::codegen::model::StructModel`] / [`ChoiceModel`].

use crate::codegen::ir_view::RuleIrView;
use crate::codegen::model::{ChoiceModel, StructModel};

/// Describes a contiguous run of `>= min_run` non-extension `OPTIONAL`/`DEFAULT` root members
/// (none of which are keyed `OpenType`s) eligible for 1-layer sparse `PreambleScan` codegen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SparsePreambleRun {
    /// Starting member offset in `0..root_cnt` where this contiguous optional run begins.
    pub member_start: usize,
    /// Number of contiguous optional/default root members in this run (`>= min_run`).
    pub member_count: usize,
    /// Starting bit position (`0..opt_count`) in the root preamble bitmap.
    pub opt_bit_start: usize,
}

/// Finds all contiguous runs of `>= min_run` optional/default non-extension, non-keyed-`OpenType`
/// root members in `s` not already claimed by a higher-priority segment pass.
pub(crate) fn find_sparse_preamble_runs(
    s: &StructModel,
    min_run: usize,
    claimed: &[bool],
) -> Vec<SparsePreambleRun> {
    let mut runs = Vec::new();
    let mut opt_pos = 0usize;
    let mut run_member_start: Option<usize> = None;
    let mut run_opt_start = 0usize;
    let mut run_len = 0usize;

    let flush = |runs: &mut Vec<SparsePreambleRun>,
                 run_member_start: &mut Option<usize>,
                 run_opt_start: usize,
                 run_len: &mut usize| {
        if let Some(ms) = run_member_start.take() {
            if *run_len >= min_run {
                runs.push(SparsePreambleRun {
                    member_start: ms,
                    member_count: *run_len,
                    opt_bit_start: run_opt_start,
                });
            }
        }
        *run_len = 0;
    };

    for f in &s.root_fields {
        let already_claimed = claimed.get(f.member_offset).copied().unwrap_or(false);
        let eligible =
            !already_claimed && f.has_preamble_bit && !f.is_extension && f.keyed_open_type.is_none();
        if eligible {
            if run_member_start.is_none() {
                run_member_start = Some(f.member_offset);
                run_opt_start = opt_pos;
                run_len = 1;
            } else {
                run_len += 1;
            }
        } else {
            flush(&mut runs, &mut run_member_start, run_opt_start, &mut run_len);
        }
        if f.has_preamble_bit {
            opt_pos += 1;
        }
    }
    flush(&mut runs, &mut run_member_start, run_opt_start, &mut run_len);

    runs
}

/// Checks whether a `SEQUENCE`/`SET` can fuse its `ext_bit + preamble` into a single `read_bits` /
/// `write_bits` call of width `opt_count + 1` (`2..=64`).
#[inline]
pub(crate) fn analyze_seq_header_fusion(ir: &RuleIrView<'_>, s: &StructModel) -> Option<u32> {
    ir.seq_header_fusion_bits(s.extensible, s.opt_root_count)
}

/// Checks whether an extensible `CHOICE` can fuse `ext_bit(0) + root_idx` on encode into a single
/// `writer.write_bits(offset, total_bits)`.
#[inline]
pub(crate) fn analyze_choice_header_fusion(ir: &RuleIrView<'_>, c: &ChoiceModel) -> Option<u32> {
    ir.choice_header_fusion_bits(c.extensible, c.root_arms.len())
}
