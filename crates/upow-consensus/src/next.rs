//! Authoritative `UPOW-TESTNET-2` emission schedule (6-Year Smooth Annual Step-Down).
//!
//! - Target block interval: 120 seconds (`262_980` blocks per approximate 365.25-day year).
//! - Six annual eras: 1,000 → 700 → 500 → 350 → 240 → 160 UPOW (max 33.3% step-down applies
//!   strictly between the first six eras; the era 6 → tail transition 160 → 100 is 37.5%).
//! - Permanent tail subsidy: 100 UPOW starting at height `1_577_881` (year 7 onward, uncapped).
//! - First fixed tail era adds ~3.39% (`26,298,000 / 775,791,000`) relative to pre-tail gross supply.
//! - Pre-tail gross issuance (`issued(1_577_880)`): `775,791,000 UPOW` (`77,579,100,000,000,000 uni`).
//! - Zero premine, zero founder allocation, uncapped duration; fees do not increase issuance and burns reduce net supply.
use upow_primitives::COIN;

/// Blocks per emission era (`365.25 * 86400 / 120 = 262,980` = 1 year).
pub const ERA: u64 = 262_980;
/// Permanent tail subsidy per block in atomic units (`100 UPOW`).
pub const FLOOR: u64 = 100 * COIN;
/// First block height paying the permanent tail subsidy (`6 * 262_980 + 1 = 1_577_881`).
pub const TAIL_START: u64 = 6 * ERA + 1;
/// Annual step-down era rewards in atomic units (years 1..=6).
pub const REWARDS: [u64; 6] = [
    1000 * COIN,
    700 * COIN,
    500 * COIN,
    350 * COIN,
    240 * COIN,
    160 * COIN,
];
/// Exact gross issuance at height `TAIL_START - 1` (`1_577_880`) in atomic units.
pub const PRE_TAIL_ISSUED_ATOMIC: u128 = 775_791_000u128 * (COIN as u128);

/// Exact block subsidy at `height` in atomic units (`uni`). Genesis (`height == 0`) pays `0`.
pub fn subsidy(height: u64) -> u64 {
    if height == 0 {
        return 0;
    }
    match (height - 1) / ERA {
        i @ 0..=5 => REWARDS[i as usize],
        _ => FLOOR,
    }
}

/// Exact cumulative gross subsidy issued across heights `1..=height` in atomic units (`u128`).
pub fn issued(mut height: u64) -> u128 {
    let mut sum = 0u128;
    for reward in REWARDS {
        let count = height.min(ERA);
        sum += u128::from(count) * u128::from(reward);
        height -= count;
    }
    sum + u128::from(height) * u128::from(FLOOR)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EmissionScheduleSummary {
    pub schedule_id: &'static str,
    pub era_blocks: u64,
    pub era_rewards_atomic: Vec<u64>,
    pub tail_subsidy_atomic: u64,
    pub tail_start_height: u64,
    pub pre_tail_issued_atomic: u128,
    pub max_supply: &'static str,
}

pub fn emission_schedule_summary() -> EmissionScheduleSummary {
    EmissionScheduleSummary {
        schedule_id: "smooth-6y-annual",
        era_blocks: ERA,
        era_rewards_atomic: REWARDS.to_vec(),
        tail_subsidy_atomic: FLOOR,
        tail_start_height: TAIL_START,
        pre_tail_issued_atomic: PRE_TAIL_ISSUED_ATOMIC,
        max_supply: "uncapped",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn emission_boundaries_and_u128_overflow_safety() {
        assert_eq!(subsidy(0), 0);
        for (i, &r) in REWARDS.iter().enumerate() {
            let start = (i as u64) * ERA + 1;
            let end = ((i as u64) + 1) * ERA;
            assert_eq!(subsidy(start), r);
            assert_eq!(subsidy(end), r);
            if i > 0 {
                assert_eq!(subsidy(start - 1), REWARDS[i - 1]);
            }
        }
        assert_eq!(subsidy(TAIL_START - 1), REWARDS[5]);
        assert_eq!(subsidy(TAIL_START), FLOOR);
        assert_eq!(subsidy(TAIL_START + 1), FLOOR);
        assert_eq!(issued(TAIL_START - 1), PRE_TAIL_ISSUED_ATOMIC);
        assert_eq!(issued(TAIL_START), PRE_TAIL_ISSUED_ATOMIC + u128::from(FLOOR));
        // Exceeds i64::MAX without wrapping when represented in u128!
        let far_height = 1_000_000_000u64;
        let far_issued = issued(far_height);
        assert!(far_issued > u128::from(i64::MAX as u64));
    }
}
