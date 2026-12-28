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

pub fn expected_devnet_target(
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

    fn extract_str(s: &str, key: &str) -> String {
        let needle = format!("\"{key}\": \"");
        let start = s.find(&needle).unwrap() + needle.len();
        let end = start + s[start..].find('"').unwrap();
        s[start..end].to_string()
    }

    #[test]
    fn asert_matches_all_17_independent_bigint_reference_vectors() {
        let json = include_str!("../../../vectors/asert_reference_vectors.json");
        let mut count = 0usize;
        for chunk in json.split("\"next_height\":").skip(1) {
            let nh_start = chunk.find('"').unwrap() + 1;
            let nh_end = nh_start + chunk[nh_start..].find('"').unwrap();
            let next_height: u64 = chunk[nh_start..nh_end].parse().unwrap();
            let parent_height: u64 = extract_str(chunk, "parent_height").parse().unwrap();
            let parent_timestamp: u64 = extract_str(chunk, "parent_timestamp").parse().unwrap();
            let expected_target = Target256::from_hex(&extract_str(chunk, "target")).unwrap();
            let expected_work_hex = extract_str(chunk, "work");

            // The independent fixtures are anchored to pilot genesis. Preserve both
            // the original vector and its elapsed time under the selected profile.
            let anchor = 1_760_000_000u64;
            let got_target = expected_next_target(next_height, parent_height, parent_timestamp,
                anchor, Target256::POW_LIMIT);
            if let Ok(shifted) = u64::try_from(i128::from(parent_timestamp)
                + i128::from(GENESIS_TIMESTAMP) - i128::from(anchor)) {
                assert_eq!(expected_devnet_target(next_height, parent_height, shifted), expected_target);
            }
            assert_eq!(
                got_target, expected_target,
                "target mismatch at next_height={next_height} parent_ts={parent_timestamp}"
            );
            let got_work = hex::encode(got_target.block_work().unwrap().to_be_bytes_64());
            assert_eq!(
                got_work, expected_work_hex,
                "work mismatch at next_height={next_height} parent_ts={parent_timestamp}"
            );
            count += 1;
        }
        assert_eq!(count, 17);
    }

    #[test]
    fn asert_fixed_point_bounds_and_monotonicity() {
        let pl = Target256::POW_LIMIT;
        assert_eq!(expected_devnet_target(1, 0, GENESIS_TIMESTAMP), pl);
        assert_eq!(expected_devnet_target(2, 1, GENESIS_TIMESTAMP + 120), pl);
        let harder = expected_devnet_target(2, 1, GENESIS_TIMESTAMP);
        assert!(harder < pl && harder >= min_target());
        let hl_fast = expected_devnet_target(2000, 1999, GENESIS_TIMESTAMP + 120 * 1999 - 172_800);
        assert!(hl_fast < pl);
        assert_eq!(expected_devnet_target(2, 1, u64::MAX), pl);
        assert_eq!(
            expected_next_target(1_000_000_000, 999_999_999, 0, GENESIS_TIMESTAMP, pl),
            min_target()
        );
        let mut prev = expected_devnet_target(50, 49, GENESIS_TIMESTAMP);
        for step in (1..=200).map(|i| i * 600u64) {
            let cur = expected_devnet_target(50, 49, GENESIS_TIMESTAMP + step);
            assert!(cur >= prev);
            prev = cur;
        }
    }

    #[test]
    fn mtp_and_local_future_drift_behavior() {
        assert_eq!(median_time_past(&[]), Err(ConsensusError::EmptyMtpWindow));
        assert_eq!(median_time_past(&[100]).unwrap(), 100);
        assert_eq!(median_time_past(&[30, 10, 20]).unwrap(), 20);
        let ts: Vec<u64> = (1..=15).collect();
        assert_eq!(median_time_past(&ts).unwrap(), 10);

        assert_eq!(
            check_local_future_drift(1_000 + 7_200, 1_000),
            FutureDriftVerdict::Accept
        );
        assert_eq!(
            check_local_future_drift(1_000 + 7_201, 1_000),
            FutureDriftVerdict::SoftDefer { drift_secs: 7_201 }
        );
    }
}
