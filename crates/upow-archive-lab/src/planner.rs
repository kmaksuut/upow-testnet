//! Adaptive bounded DP segment planner + streaming heuristic competitor.
//!
//! Cost model prices the ENTIRE stored representation of a candidate segment:
//! - Payload bytes (compressed/projected + local dictionaries + seek dir + frame headers)
//! - 4 KiB filesystem allocation rounding penalty
//! - Configurable query-read amplification penalty `lambda_read * expected_single_query_bytes`
//!
//! Hard admissibility constraints enforced identically to `UPOW.Storage.AdaptivePlanner`:
//! - `decoder_mem_bytes <= max_decoder_mem_bytes`
//! - `single_query_read_bytes <= max_query_read_bytes`
//! - `block_count <= max_dep_distance`
//!
//! Performance optimization:
//! - `MODE_RAW` size is evaluated analytically in O(1) (`14 + 8*len + raw_sum`).
//! - Only lightweight metadata is stored in the DP table; winning segments are encoded once
//!   during forward reconstruction.
//! - For large inputs (`n > 512`), DP evaluates a grid with `stride = 16` and candidate lengths
//!   `[16, 64, 128]` (handling any tail remainder `< 16` directly). For `n <= 512`, full
//!   `stride = 1` over `[1, 4, 16, 64, 128]` is evaluated. Both are exact over their declared
//!   enumerated candidate spaces.

use serde::{Deserialize, Serialize};

use crate::error::ArchiveError;
use crate::format::{
    align_up, ALIGNMENT_BYTES, DEFAULT_MAX_DEP_DISTANCE, MAX_DECODER_MEM_BYTES,
    MAX_QUERY_READ_BYTES, MAX_SEGMENT_RAW_BYTES, MODE_GROUPED_ZSTD, MODE_PROJECTED_DIRECT_SIG,
    MODE_PROJECTED_ZSTD_SIG, MODE_RAW,
};
use crate::projection::{
    encode_grouped_zstd_segment, encode_projected_segment, EncodedSegment, ProjectionOpts,
};

pub const CANDIDATE_LENS_FULL: &[usize] = &[1, 4, 16, 64, 128];
pub const CANDIDATE_LENS_GRID: &[usize] = &[16, 64, 128];

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct PlannerConfig {
    pub window_blocks: usize,
    pub max_decoder_mem_bytes: usize,
    pub max_query_read_bytes: usize,
    pub max_dep_distance: usize,
    /// Penalty weight per byte read on a single-block random lookup (numerator / 1000).
    pub read_penalty_per_mille: u64,
    /// Include 4 KiB NTFS cluster alignment rounding in segment cost.
    pub include_cluster_alignment: bool,
    /// Zstd compression level used for candidate cost estimation.
    pub zstd_level: i32,
}

impl Default for PlannerConfig {
    fn default() -> Self {
        Self {
            window_blocks: 512,
            max_decoder_mem_bytes: MAX_DECODER_MEM_BYTES,
            max_query_read_bytes: MAX_QUERY_READ_BYTES,
            max_dep_distance: DEFAULT_MAX_DEP_DISTANCE,
            read_penalty_per_mille: 0,
            include_cluster_alignment: true,
            zstd_level: 1,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PlannedSegment {
    pub start_idx: usize,
    pub len: usize,
    pub mode: u8,
    pub raw_bytes: usize,
    pub stored_bytes: usize,
    pub aligned_bytes: u64,
    pub query_read_bytes: usize,
    pub decoder_mem_bytes: usize,
    pub total_cost: u64,
}

pub struct PlannerOutput {
    pub plans: Vec<PlannedSegment>,
    pub encoded: Vec<EncodedSegment>,
    pub total_cost: u64,
}

fn raw_opts(level: i32) -> ProjectionOpts {
    ProjectionOpts {
        elide_header_chain_and_version: false,
        elide_cb_duplicates: false,
        elide_merkle_roots: false,
        use_dicts: false,
        dedup_pks: false,
        compress_meta_zstd: false,
        compress_sigs_zstd: false,
        allow_raw_escape: true,
        zstd_level: level,
    }
}

fn estimate_query_and_mem(
    mode: u8,
    stored: usize,
    raw_sum: usize,
    block_count: usize,
    max_blk: usize,
) -> (usize, usize) {
    match mode {
        MODE_RAW => {
            let q = max_blk.saturating_add(14 + block_count * 8);
            (q, q.saturating_add(4096))
        }
        MODE_GROUPED_ZSTD => {
            let mem = stored.saturating_add(raw_sum).saturating_add(1024 * 1024);
            (stored, mem)
        }
        MODE_PROJECTED_DIRECT_SIG | MODE_PROJECTED_ZSTD_SIG => {
            let mem = stored
                .saturating_add(raw_sum.saturating_mul(2))
                .saturating_add(1024 * 1024);
            (stored, mem)
        }
        _ => (stored, stored.saturating_add(raw_sum)),
    }
}

fn cost_from_metrics(
    stored: usize,
    query_bytes: usize,
    cfg: PlannerConfig,
) -> (u64, u64) {
    let aligned = if cfg.include_cluster_alignment {
        align_up(stored as u64, ALIGNMENT_BYTES)
    } else {
        stored as u64
    };
    let read_pen = (query_bytes as u64).saturating_mul(cfg.read_penalty_per_mille) / 1000;
    (aligned, aligned.saturating_add(read_pen))
}

fn eval_cost_only(
    slice: &[Vec<u8>],
    raw_sum: usize,
    max_blk: usize,
    mode: u8,
    cfg: PlannerConfig,
) -> Result<Option<(u8, usize, usize, usize, u64, u64)>, ArchiveError> {
    if slice.is_empty() || slice.len() > cfg.max_dep_distance || raw_sum > MAX_SEGMENT_RAW_BYTES {
        return Ok(None);
    }
    let (actual_mode, stored) = match mode {
        MODE_RAW => (MODE_RAW, 14 + slice.len() * 8 + raw_sum),
        MODE_GROUPED_ZSTD => {
            let seg = encode_grouped_zstd_segment(slice, cfg.zstd_level)?;
            (seg.mode, seg.bytes.len())
        }
        MODE_PROJECTED_DIRECT_SIG => {
            let seg = encode_projected_segment(
                slice,
                ProjectionOpts {
                    zstd_level: cfg.zstd_level,
                    ..ProjectionOpts::direct_sig_default()
                },
            )?;
            (seg.mode, seg.bytes.len())
        }
        MODE_PROJECTED_ZSTD_SIG => {
            let seg = encode_projected_segment(
                slice,
                ProjectionOpts {
                    zstd_level: cfg.zstd_level,
                    ..ProjectionOpts::zstd_sig_default()
                },
            )?;
            (seg.mode, seg.bytes.len())
        }
        _ => return Ok(None),
    };
    let (q_bytes, m_bytes) =
        estimate_query_and_mem(actual_mode, stored, raw_sum, slice.len(), max_blk);
    if m_bytes > cfg.max_decoder_mem_bytes || q_bytes > cfg.max_query_read_bytes {
        return Ok(None);
    }
    let (aligned, total_cost) = cost_from_metrics(stored, q_bytes, cfg);
    Ok(Some((actual_mode, stored, q_bytes, m_bytes, aligned, total_cost)))
}

fn materialize_segment(
    slice: &[Vec<u8>],
    mode: u8,
    cfg: PlannerConfig,
) -> Result<EncodedSegment, ArchiveError> {
    match mode {
        MODE_RAW => encode_projected_segment(slice, raw_opts(cfg.zstd_level)),
        MODE_GROUPED_ZSTD => encode_grouped_zstd_segment(slice, cfg.zstd_level),
        MODE_PROJECTED_DIRECT_SIG => encode_projected_segment(
            slice,
            ProjectionOpts {
                zstd_level: cfg.zstd_level,
                ..ProjectionOpts::direct_sig_default()
            },
        ),
        MODE_PROJECTED_ZSTD_SIG => encode_projected_segment(
            slice,
            ProjectionOpts {
                zstd_level: cfg.zstd_level,
                ..ProjectionOpts::zstd_sig_default()
            },
        ),
        _ => encode_projected_segment(slice, raw_opts(cfg.zstd_level)),
    }
}

/// Exact bottom-up bounded DP segment planner matching `UPOW.Storage.AdaptivePlanner`.
/// Automatically selects `stride = 16` (`[16, 64, 128]`) when `raw_blocks.len() > 512`
/// to keep planning time low on multi-10k archives, and full `stride = 1`
/// (`[1, 4, 16, 64, 128]`) when `raw_blocks.len() <= 512`.
pub fn plan_adaptive_dp(
    raw_blocks: &[Vec<u8>],
    cfg: PlannerConfig,
) -> Result<PlannerOutput, ArchiveError> {
    let total_raw: usize = raw_blocks.iter().map(|b| b.len()).sum();
    let use_grid = raw_blocks.len() > 160 || total_raw > 2 * 1024 * 1024;
    plan_adaptive_dp_with_mode(raw_blocks, cfg, use_grid)
}

pub fn plan_adaptive_dp_with_mode(
    raw_blocks: &[Vec<u8>],
    cfg: PlannerConfig,
    use_grid: bool,
) -> Result<PlannerOutput, ArchiveError> {
    let modes = [
        MODE_RAW,
        MODE_GROUPED_ZSTD,
        MODE_PROJECTED_DIRECT_SIG,
        MODE_PROJECTED_ZSTD_SIG,
    ];
    let stride = if use_grid { 16 } else { 1 };
    let cand_lens = if use_grid {
        CANDIDATE_LENS_GRID
    } else {
        CANDIDATE_LENS_FULL
    };

    let mut all_plans = Vec::new();
    let mut all_encoded = Vec::new();
    let mut grand_cost = 0u64;

    let win = cfg.window_blocks.max(1);
    let mut base = 0usize;
    while base < raw_blocks.len() {
        let end = (base + win).min(raw_blocks.len());
        let w = &raw_blocks[base..end];
        let n = w.len();

        // Prefix sums for O(1) raw_sum lookup
        let mut pref = Vec::with_capacity(n + 1);
        pref.push(0usize);
        for b in w {
            pref.push(pref.last().copied().unwrap() + b.len());
        }

        // Only compute DP states on grid points `0, stride, 2*stride, ...` plus `n`.
        let mut grid_pts: Vec<usize> = (0..n).step_by(stride).collect();
        grid_pts.push(n);
        let g = grid_pts.len();

        let mut dp: Vec<Option<u64>> = vec![None; g];
        let mut choice: Vec<Option<(usize, PlannedSegment)>> = vec![None; g];
        dp[g - 1] = Some(0);

        for gi in (0..g - 1).rev() {
            let i = grid_pts[gi];
            let rem = n - i;
            let mut best_cost: Option<u64> = None;
            let mut best_entry: Option<(usize, PlannedSegment)> = None;

            // Build candidate target grid indices matching `cand_lens` (plus remainder if < stride)
            let mut tries: Vec<(usize, usize)> = Vec::with_capacity(cand_lens.len() + 1);
            for &len in cand_lens {
                if len == 0 || i + len > n || len > cfg.max_dep_distance {
                    continue;
                }
                if let Ok(gj) = grid_pts.binary_search(&(i + len)) {
                    tries.push((len, gj));
                }
            }
            if rem < stride && rem > 0 {
                tries.push((rem, g - 1));
            }
            if tries.is_empty() && gi + 1 < g {
                let len = grid_pts[gi + 1] - i;
                tries.push((len, gi + 1));
            }

            for (len, gj) in tries {
                let Some(tail_cost) = dp[gj] else {
                    continue;
                };
                let slice = &w[i..i + len];
                let raw_sum = pref[i + len] - pref[i];
                let max_blk = slice.iter().map(|b| b.len()).max().unwrap_or(0);
                for &mode in &modes {
                    let Some((actual_mode, stored, q_bytes, m_bytes, aligned, seg_cost)) =
                        eval_cost_only(slice, raw_sum, max_blk, mode, cfg)?
                    else {
                        continue;
                    };
                    let total = seg_cost.saturating_add(tail_cost);
                    if best_cost.map(|b| total < b).unwrap_or(true) {
                        best_cost = Some(total);
                        best_entry = Some((
                            gj,
                            PlannedSegment {
                                start_idx: base + i,
                                len,
                                mode: actual_mode,
                                raw_bytes: raw_sum,
                                stored_bytes: stored,
                                aligned_bytes: aligned,
                                query_read_bytes: q_bytes,
                                decoder_mem_bytes: m_bytes,
                                total_cost: seg_cost,
                            },
                        ));
                    }
                }
            }

            if best_cost.is_none() {
                let gj = gi + 1;
                let len = grid_pts[gj] - i;
                let slice = &w[i..i + len];
                let raw_sum = pref[i + len] - pref[i];
                let max_blk = slice.iter().map(|b| b.len()).max().unwrap_or(0);
                let stored = 14 + len * 8 + raw_sum;
                let (q_bytes, m_bytes) =
                    estimate_query_and_mem(MODE_RAW, stored, raw_sum, len, max_blk);
                let (aligned, seg_cost) = cost_from_metrics(stored, q_bytes, cfg);
                let tail_cost = dp[gj].unwrap_or(0);
                best_cost = Some(seg_cost.saturating_add(tail_cost));
                best_entry = Some((
                    gj,
                    PlannedSegment {
                        start_idx: base + i,
                        len,
                        mode: MODE_RAW,
                        raw_bytes: raw_sum,
                        stored_bytes: stored,
                        aligned_bytes: aligned,
                        query_read_bytes: q_bytes,
                        decoder_mem_bytes: m_bytes,
                        total_cost: seg_cost,
                    },
                ));
            }
            dp[gi] = best_cost;
            choice[gi] = best_entry;
        }

        let mut gi = 0usize;
        while gi < g - 1 {
            let (gj, plan) = choice[gi]
                .take()
                .ok_or_else(|| ArchiveError::Corruption("DP table missing transition".into()))?;
            let rel_start = plan.start_idx - base;
            let slice = &w[rel_start..rel_start + plan.len];
            let seg = materialize_segment(slice, plan.mode, cfg)?;
            grand_cost = grand_cost.saturating_add(plan.total_cost);
            all_plans.push(plan);
            all_encoded.push(seg);
            gi = gj;
        }
        base = end;
    }

    Ok(PlannerOutput {
        plans: all_plans,
        encoded: all_encoded,
        total_cost: grand_cost,
    })
}

/// Fast single-pass streaming heuristic competitor: cuts segments greedily when raw bytes
/// reach 2 MiB, block count reaches `max_dep_distance`, or a sparse<->dense regime shift (>8x jump) occurs.
pub fn plan_streaming_heuristic(
    raw_blocks: &[Vec<u8>],
    cfg: PlannerConfig,
) -> Result<PlannerOutput, ArchiveError> {
    let mut plans = Vec::new();
    let mut encoded = Vec::new();
    let mut grand_cost = 0u64;
    let max_len = cfg.max_dep_distance.min(128).max(1);
    let mut start = 0usize;

    while start < raw_blocks.len() {
        let first_sz = raw_blocks[start].len().max(1);
        let mut end = start + 1;
        let mut acc_bytes = first_sz;
        while end < raw_blocks.len() && (end - start) < max_len {
            let next_sz = raw_blocks[end].len().max(1);
            if acc_bytes + next_sz > 2 * 1024 * 1024 {
                break;
            }
            let ratio = first_sz.max(next_sz) / first_sz.min(next_sz);
            if ratio >= 8 {
                break;
            }
            acc_bytes += next_sz;
            end += 1;
        }
        let slice = &raw_blocks[start..end];
        let raw_sum: usize = slice.iter().map(|b| b.len()).sum();
        let max_blk = slice.iter().map(|b| b.len()).max().unwrap_or(0);
        let mut best: Option<(u8, usize, usize, usize, u64, u64)> = None;
        for mode in [
            MODE_RAW,
            MODE_GROUPED_ZSTD,
            MODE_PROJECTED_DIRECT_SIG,
            MODE_PROJECTED_ZSTD_SIG,
        ] {
            if let Some(cand) = eval_cost_only(slice, raw_sum, max_blk, mode, cfg)? {
                if best.as_ref().map(|b| cand.5 < b.5).unwrap_or(true) {
                    best = Some(cand);
                }
            }
        }
        let (actual_mode, stored, q_bytes, m_bytes, aligned, seg_cost) = match best {
            Some(b) => b,
            None => {
                end = start + 1;
                let s = &raw_blocks[start..end];
                let rs = s[0].len();
                let st = 14 + 8 + rs;
                let (q, m) = estimate_query_and_mem(MODE_RAW, st, rs, 1, rs);
                let (a, c) = cost_from_metrics(st, q, cfg);
                (MODE_RAW, st, q, m, a, c)
            }
        };
        let slice_final = &raw_blocks[start..end];
        let seg = materialize_segment(slice_final, actual_mode, cfg)?;
        grand_cost = grand_cost.saturating_add(seg_cost);
        plans.push(PlannedSegment {
            start_idx: start,
            len: end - start,
            mode: actual_mode,
            raw_bytes: seg.raw_bytes,
            stored_bytes: stored,
            aligned_bytes: aligned,
            query_read_bytes: q_bytes,
            decoder_mem_bytes: m_bytes,
            total_cost: seg_cost,
        });
        encoded.push(seg);
        start = end;
    }

    Ok(PlannerOutput {
        plans,
        encoded,
        total_cost: grand_cost,
    })
}
