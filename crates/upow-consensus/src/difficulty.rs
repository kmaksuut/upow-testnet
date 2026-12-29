//! Exact integer `DAA-03-6H` (branch-local MTP-clock ASERT) and legacy `aserti3-2d`
//! difficulty adjustment, Median-Time-Past, and local future-drift soft-defer policy.

use crate::ConsensusError;
use upow_primitives::{
    Target256, ASERT_HALF_LIFE_SECS, DAA_HALF_LIFE_SECS, DAA_MAX_MTP_STEP_SECS, GENESIS_TIMESTAMP,
    MAX_FUTURE_DRIFT_SECS, MTP_WINDOW, TARGET_BLOCK_SPACING_SECS, U512,
};

const RADIX: i128 = 65_536;
const C1: u128 = 195_766_423_245_049;
const C2: u128 = 971_821_376;
const C3: u128 = 5_127;

/// Branch-local DAA-03 clock state persisted per block header and undone on reorg.
/// Excludes genesis idle time completely (`elapsed_secs = 0` at height 0 and height 1).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DaaClockState {
    pub elapsed_secs: u64,
    pub mtp_secs: u64,
}

impl DaaClockState {
    pub const GENESIS: Self = Self {
        elapsed_secs: 0,
        mtp_secs: 0,
    };
}

/// Removes the startup upper-median lag across the first 11 mined blocks.
/// Equivalent recurrence: `age(1) = 0, age(2) = 0`, increment by 1 on parent `p >= 2` iff `p > 11 || p % 2 == 0`.
pub fn daa03_reference_age(next_height: u64) -> u64 {
    if next_height <= 2 {
        return 0;
    }
    let k = next_height - 2;
    k.saturating_sub((k / 2).min(5))
}

/// Advances the branch-local DAA-03 clock after mining/validating a block at `height`.
/// `mined_recent_timestamps_including_self` must contain the last `min(11, height)` mined
/// block timestamps on this branch (**excluding genesis**).
pub fn advance_daa_clock(
    height: u64,
    parent_clock: DaaClockState,
    mined_recent_timestamps_including_self: &[u64],
    max_mtp_step_secs: u64,
) -> Result<DaaClockState, ConsensusError> {
    if height == 0 {
        return Ok(DaaClockState::GENESIS);
    }
    if mined_recent_timestamps_including_self.is_empty() {
        return Err(ConsensusError::EmptyMtpWindow);
    }
    let m = median_time_past(mined_recent_timestamps_including_self)?;
    if height == 1 {
        return Ok(DaaClockState {
            elapsed_secs: 0,
            mtp_secs: m,
        });
    }
    let step = m.saturating_sub(parent_clock.mtp_secs).min(max_mtp_step_secs);
    let elapsed_secs = parent_clock
        .elapsed_secs
        .checked_add(step)
        .ok_or(ConsensusError::AmountOverflow)?;
    Ok(DaaClockState {
        elapsed_secs,
        mtp_secs: m,
    })
}

/// Shared exact integer ASERT fixed-point calculation from signed time error `delta`.
pub fn asert_target_from_delta(
    base_target: Target256,
    delta: i128,
    half_life_secs: i128,
    pow_limit: Target256,
) -> Target256 {
    if half_life_secs <= 0 {
        return pow_limit;
    }
    // Saturate exponent safely before multiplying by RADIX
    let max_delta = i128::MAX / RADIX;
    let exp = if delta > max_delta {
        return pow_limit;
    } else if delta < -max_delta {
        return min_target();
    } else {
        (delta * RADIX) / half_life_secs // trunc_toward_zero
    };

    let s = exp.div_euclid(RADIX); // floor(exp / 65536)
    let f = (exp - RADIX * s) as u128; // 0..=65535

    let poly = C1 * f + C2 * f * f + C3 * f * f * f + (1u128 << 47);
    let factor = (RADIX as u64) + ((poly >> 48) as u64);

    // Saturation guards BEFORE shifting so no oversized bigint/shift occurs
    if s < -512 {
        return min_target();
    }
    if s >= 256 {
        return pow_limit;
    }

    let base = base_target
        .to_u512()
        .checked_mul_u64(factor)
        .expect("target * factor < 2^273 fits in U512");

    let raw = if s >= 0 {
        match base.checked_shl_bits(s as usize) {
            None => return pow_limit,
            Some(shifted) => shifted.shr_bits(16),
        }
    } else {
        let right = 16usize + ((-s) as usize);
        base.shr_bits(right)
    };

    clamp_target(raw, pow_limit)
}

/// Computes `expected_next_target` under branch-local `DAA-03-6H` (active on `UPOW-TESTNET-2`).
/// First two blocks (`next_height <= 2`) use the launch-calibrated `base_target`.
pub fn expected_next_target_daa03(
    next_height: u64,
    parent_clock: DaaClockState,
    base_target: Target256,
    pow_limit: Target256,
    half_life_secs: i128,
) -> Target256 {
    if next_height <= 2 {
        return base_target.min(pow_limit);
    }
    let age = daa03_reference_age(next_height);
    let ideal_dt = TARGET_BLOCK_SPACING_SECS.saturating_mul(age as i128);
    let delta = (parent_clock.elapsed_secs as i128).saturating_sub(ideal_dt);
    asert_target_from_delta(base_target, delta, half_life_secs, pow_limit)
}

/// Convenience helper for `UPOW-TESTNET-2` default DAA-03-6H parameters.
pub fn expected_testnet2_target(next_height: u64, parent_clock: DaaClockState) -> Target256 {
    expected_next_target_daa03(
        next_height,
        parent_clock,
        Target256::DAA_BASE_TARGET,
        Target256::POW_LIMIT,
        DAA_HALF_LIFE_SECS,
    )
}

/// Default `DAA_MAX_MTP_STEP_SECS` helper.
pub const fn default_daa_max_mtp_step() -> u64 {
    DAA_MAX_MTP_STEP_SECS
}

/// Local-only future timestamp policy (NOT a permanent consensus rejection).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FutureDriftVerdict {
    Accept,
    SoftDefer { drift_secs: u64 },
}

/// Checks whether a header timestamp exceeds local clock by more than `MAX_FUTURE_DRIFT_SECS` (7200 s).
/// Headers beyond this window are soft-deferred locally and NOT permanently banned.
pub fn check_local_future_drift(block_ts: u64, local_unix_now: u64) -> FutureDriftVerdict {
    let drift = block_ts.saturating_sub(local_unix_now);
    if drift > MAX_FUTURE_DRIFT_SECS {
        FutureDriftVerdict::SoftDefer { drift_secs: drift }
    } else {
        FutureDriftVerdict::Accept
    }
}

/// Legacy genesis-anchored integer ASERT (`UPOW-TESTNET-1`, 48h half-life).
/// Kept for historical 2,822-header replay and regression comparisons.
pub fn expected_legacy_asert_target(
    next_height: u64,
    parent_height: u64,
    parent_timestamp: u64,
    genesis_timestamp: u64,
    pow_limit: Target256,
) -> Target256 {
    if next_height <= 1 {
        return pow_limit;
    }
    let dh = (parent_height as i128) - 1;
    let dt = (parent_timestamp as i128) - (genesis_timestamp as i128);
    let ideal_dt = TARGET_BLOCK_SPACING_SECS.saturating_mul(dh.saturating_add(1));
    let delta = dt.saturating_sub(ideal_dt);
    asert_target_from_delta(pow_limit, delta, ASERT_HALF_LIFE_SECS, pow_limit)
}

/// Computes legacy `expected_next_target` (alias for `expected_legacy_asert_target`).
pub fn expected_next_target(
    next_height: u64,
    parent_height: u64,
    parent_timestamp: u64,
    genesis_timestamp: u64,
    pow_limit: Target256,
) -> Target256 {
    expected_legacy_asert_target(
        next_height,
        parent_height,
        parent_timestamp,
        genesis_timestamp,
        pow_limit,
    )
}

pub fn expected_pilot_target(
    next_height: u64,
    parent_height: u64,
    parent_timestamp: u64,
) -> Target256 {
    expected_next_target(
        next_height,
        parent_height,
        parent_timestamp,
        GENESIS_TIMESTAMP,
        Target256::POW_LIMIT,
    )
}

fn min_target() -> Target256 {
    let mut b = [0u8; 32];
    b[31] = 1;
    Target256(b)
}

fn clamp_target(raw: U512, pow_limit: Target256) -> Target256 {
    if raw.is_zero() {
        return min_target();
    }
    match raw.to_be_bytes_32_checked() {
        None => pow_limit,
        Some(b) => {
            let t = Target256(b);
            if t > pow_limit {
                pow_limit
            } else {
                t
            }
        }
    }
}

/// Median-Time-Past over up to the last `MTP_WINDOW` (11) header timestamps (including parent).
/// Fallible: returns `Err(ConsensusError::EmptyMtpWindow)` instead of panicking (A-07).
pub fn median_time_past(recent_timestamps: &[u64]) -> Result<u64, ConsensusError> {
    if recent_timestamps.is_empty() {
        return Err(ConsensusError::EmptyMtpWindow);
    }
    let start = recent_timestamps.len().saturating_sub(MTP_WINDOW);
    let mut window = recent_timestamps[start..].to_vec();
    window.sort_unstable();
    Ok(window[window.len() / 2])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn daa03_6h_matches_python_reference_vectors_bit_for_bit() {
        let genesis_ts = 1_798_502_400u64;
        let offsets: [u64; 22] = [
            72_368, 120, 120, 120, 120, 120, 120, 120, 120, 120, 120, 120, 120,
            30 * 86_400, 1, 1, 1, 1, 1, 3600, 120, 60,
        ];
        let mut ts = genesis_ts;
        let mut mined_recent = Vec::new();
        let mut clock = DaaClockState::GENESIS;
        for (i, dt) in offsets.iter().enumerate() {
            let h = (i as u64) + 1;
            ts += dt;
            mined_recent.push(ts);
            if mined_recent.len() > MTP_WINDOW {
                mined_recent.remove(0);
            }
            clock = advance_daa_clock(h, clock, &mined_recent, DAA_MAX_MTP_STEP_SECS).unwrap();
            let next_tgt = expected_testnet2_target(h + 1, clock);
            match h {
                1 => {
                    assert_eq!(clock.elapsed_secs, 0);
                    assert_eq!(next_tgt, Target256::DAA_BASE_TARGET);
                }
                2 | 13 | 14 => {
                    assert_eq!(next_tgt, Target256::DAA_BASE_TARGET);
                }
                19 => {
                    assert_eq!(clock.elapsed_secs, 12_240);
                    assert_eq!(
                        hex::encode(next_tgt.0),
                        "006029dddddddddddddddddddddddddddddddddddddddddddddddddddddddddc"
                    );
                }
                22 => {
                    assert_eq!(clock.elapsed_secs, 12_243);
                    assert_eq!(
                        hex::encode(next_tgt.0),
                        "005f119999999999999999999999999999999999999999999999999999999997"
                    );
                }
                _ => {}
            }
        }
        let t_neg = asert_target_from_delta(
            Target256::DAA_BASE_TARGET,
            -3600,
            DAA_HALF_LIFE_SECS,
            Target256::POW_LIMIT,
        );
        assert_eq!(
            hex::encode(t_neg.0),
            "003cd35555555555555555555555555555555555555555555555555555555554"
        );
    }

    #[test]
    fn daa03_clock_undo_is_branch_local() {
        let c1 = advance_daa_clock(1, DaaClockState::GENESIS, &[1_800_000_000], DAA_MAX_MTP_STEP_SECS).unwrap();
        let c2a = advance_daa_clock(2, c1, &[1_800_000_000, 1_800_000_120], DAA_MAX_MTP_STEP_SECS).unwrap();
        let c2b = advance_daa_clock(2, c1, &[1_800_000_000, 1_800_000_010], DAA_MAX_MTP_STEP_SECS).unwrap();
        assert_eq!(c2a.elapsed_secs, 120);
        assert_eq!(c2b.elapsed_secs, 10);
        // Recomputing branch B from saved c1 reproduces identical state.
        let c2b_again = advance_daa_clock(2, c1, &[1_800_000_000, 1_800_000_010], DAA_MAX_MTP_STEP_SECS).unwrap();
        assert_eq!(c2b, c2b_again);
    }
}
