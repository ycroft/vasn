//! Sparse preamble bitmap scan (`SparsePreamble`) and `SEQUENCE`/`CHOICE` header bit-fusion
//! recognizers.

use vasn_ir::{IrTables, TypeId};

use crate::codegen::ir_query::seq_member_open_type_key;
use crate::codegen::opt::rule_spec::PerRuleSpec;

/// Describes a contiguous run of `>= 8` non-extension `OPTIONAL`/`DEFAULT` root members
/// (none of which are keyed `OpenType`s) eligible for 1-layer sparse `PreambleScan` codegen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SparsePreambleRun {
    /// Starting member offset in `0..root_cnt` where this contiguous optional run begins.
    pub member_start: usize,
    /// Number of contiguous optional/default root members in this run (`>= 8`).
    pub member_count: usize,
    /// Starting bit position (`0..opt_count`) in the root preamble bitmap.
    pub opt_bit_start: usize,
}

/// Minimum contiguous optional/default root member run length for `SparsePreambleRun` emission.
pub const MIN_SPARSE_PREAMBLE_RUN: usize = 8;

/// Finds all contiguous runs of `>= 8` optional/default non-extension, non-keyed-`OpenType`
/// root members in `seq_tid` for sparse `leading_zeros()` / `extract_set_indices` codegen.
///
/// Member ranges returned here are strictly disjoint from `FixedBitWindow` runs (which only
/// cover mandatory `!m.has_preamble_bit()` root members).
pub fn find_sparse_preamble_runs(tables: &IrTables<'_>, seq_tid: TypeId) -> Vec<SparsePreambleRun> {
    let Some(desc) = tables.aper_type(seq_tid) else {
        return Vec::new();
    };
    let start = desc.payload_start as usize;
    let root_cnt = usize::from(desc.payload_count);
    let Some(members) = tables.members.get(start..start + root_cnt) else {
        return Vec::new();
    };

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
            if *run_len >= MIN_SPARSE_PREAMBLE_RUN {
                runs.push(SparsePreambleRun {
                    member_start: ms,
                    member_count: *run_len,
                    opt_bit_start: run_opt_start,
                });
            }
        }
        *run_len = 0;
    };

    for (i, m) in members.iter().enumerate() {
        let has_bit = m.has_preamble_bit();
        let eligible = has_bit
            && !m.is_extension()
            && seq_member_open_type_key(tables, seq_tid, i).is_none();
        if eligible {
            if run_member_start.is_none() {
                run_member_start = Some(i);
                run_opt_start = opt_pos;
                run_len = 1;
            } else {
                run_len += 1;
            }
        } else {
            flush(&mut runs, &mut run_member_start, run_opt_start, &mut run_len);
        }
        if has_bit {
            opt_pos += 1;
        }
    }
    flush(&mut runs, &mut run_member_start, run_opt_start, &mut run_len);

    runs
}

/// Checks whether a `SEQUENCE`/`SET` can fuse its `ext_bit + preamble` into a single `read_bits` /
/// `write_bits` call of width `opt_count + 1` (`2..=64`).
pub fn analyze_seq_header_fusion(
    tables: &IrTables<'_>,
    spec: PerRuleSpec,
    seq_tid: TypeId,
) -> Option<u32> {
    let desc = tables.aper_type(seq_tid)?;
    let start = desc.payload_start as usize;
    let root_cnt = usize::from(desc.payload_count);
    let opt_count = tables
        .members
        .get(start..start + root_cnt)?
        .iter()
        .filter(|m| m.has_preamble_bit())
        .count();
    spec.seq_header_fusion_bits(desc.is_extensible(), opt_count)
}

/// Checks whether an extensible `CHOICE` can fuse `ext_bit(0) + root_idx` on encode into a single
/// `writer.write_bits(offset, total_bits)`.
pub fn analyze_choice_header_fusion(
    tables: &IrTables<'_>,
    spec: PerRuleSpec,
    choice_tid: TypeId,
) -> Option<u32> {
    let desc = tables.aper_type(choice_tid)?;
    spec.choice_header_fusion_bits(desc.is_extensible(), usize::from(desc.payload_count))
}
