//! Exact integer `aserti3-2d` difficulty adjustment, Median-Time-Past, and
//! local future-drift soft-defer policy (Section 5.1 & P1-09/P1-10).

use crate::ConsensusError;
use upow_primitives::{
    Target256, ASERT_HALF_LIFE_SECS, GENESIS_TIMESTAMP, MAX_FUTURE_DRIFT_SECS, MTP_WINDOW,
    TARGET_BLOCK_SPACING_SECS, U512,
};

const RADIX: i128 = 65_536;
const C1: u128 = 195_766_423_245_049;
const C2: u128 = 971_821_376;
const C3: u128 = 5_127;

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

/// Computes `expected_next_target` for `next_height >= 1` using exact integer ASERT.
/// Anchored at `A = PowLimit = 2^252 - 1` and `genesis.timestamp`.
pub fn expected_next_target(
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

    // Saturate exponent safely before multiplying by RADIX
    let max_delta = i128::MAX / RADIX;
    let exp = if delta > max_delta {
        return pow_limit;
    } else if delta < -max_delta {
        return min_target();
    } else {
        (delta * RADIX) / ASERT_HALF_LIFE_SECS // trunc_toward_zero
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

    let base = pow_limit
        .to_u512()
        .checked_mul_u64(factor)
        .expect("pow_limit * factor < 2^273 fits in U512");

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
