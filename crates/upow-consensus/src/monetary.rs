//! The public testnet uses the permanent tail schedule. The pilot retains its finite schedule.

#[cfg(not(feature = "public-testnet"))]
use upow_primitives::NOMINAL_MAX_SUPPLY;
use upow_primitives::{HALVING_INTERVAL, INITIAL_SUBSIDY};

/// Exact block subsidy at `height` in atomic units (integer floor, zero float).
pub fn block_subsidy(height: u64) -> u64 {
    if upow_primitives::PUBLIC_TESTNET {
        return crate::next::subsidy(height);
    }
    if height == 0 {
        return 0;
    }
    let era = (height - 1) / HALVING_INTERVAL;
    if era >= 64 {
        0
    } else {
        INITIAL_SUBSIDY >> era
    }
}

/// Exact total minted atomic units across all 30 positive reward eras: `2,099,999,986,350,000`.
#[cfg(not(feature = "public-testnet"))]
pub fn exact_max_minted_atomic() -> u64 {
    let mut sum: u64 = 0;
    let mut era: u32 = 0;
    loop {
        let r = INITIAL_SUBSIDY >> era;
        if r == 0 {
            break;
        }
        sum += r.checked_mul(HALVING_INTERVAL).expect("fits in u64");
        era += 1;
    }
    sum
}

/// Exact cumulative block subsidy minted across heights `1..=height` (0 at height 0).
/// Checked integer arithmetic; zero floating point.
pub fn cumulative_subsidy_through(height: u64) -> Result<u64, crate::ConsensusError> {
    if upow_primitives::PUBLIC_TESTNET {
        return u64::try_from(crate::next::issued(height))
            .map_err(|_| crate::ConsensusError::AmountOverflow);
    }
    if height == 0 {
        return Ok(0);
    }
    let mut remaining = height;
    let mut era: u32 = 0;
    let mut sum: u64 = 0;
    while remaining > 0 {
        let r = if era >= 64 { 0 } else { INITIAL_SUBSIDY >> era };
        if r == 0 {
            break;
        }
        let blocks_in_era = remaining.min(HALVING_INTERVAL);
        let term = r
            .checked_mul(blocks_in_era)
            .ok_or(crate::ConsensusError::AmountOverflow)?;
        sum = sum
            .checked_add(term)
            .ok_or(crate::ConsensusError::AmountOverflow)?;
        remaining -= blocks_in_era;
        era += 1;
    }
    Ok(sum)
}

#[cfg(not(feature = "public-testnet"))]
pub const NOMINAL_CAP_REMAINDER_ATOMIC: u64 = NOMINAL_MAX_SUPPLY - 2_099_999_986_350_000;

#[cfg(all(test, not(feature = "public-testnet")))]
mod tests {
    use super::*;

    #[test]
    fn exact_emission_and_halving_boundaries() {
        assert_eq!(block_subsidy(0), 0);
        assert_eq!(block_subsidy(1), INITIAL_SUBSIDY);
        assert_eq!(block_subsidy(HALVING_INTERVAL), INITIAL_SUBSIDY);
        assert_eq!(block_subsidy(HALVING_INTERVAL + 1), INITIAL_SUBSIDY / 2);
        // Era 29 is last positive era (1_000_000_000 >> 29 == 1)
        assert_eq!(block_subsidy(30 * HALVING_INTERVAL), 1);
        assert_eq!(block_subsidy(30 * HALVING_INTERVAL + 1), 0);
        assert_eq!(block_subsidy(u64::MAX), 0);

        let total = exact_max_minted_atomic();
        assert_eq!(total, 2_099_999_986_350_000);
        assert_eq!(NOMINAL_MAX_SUPPLY - total, 13_650_000);
        assert_eq!(NOMINAL_CAP_REMAINDER_ATOMIC, 13_650_000);

        assert_eq!(cumulative_subsidy_through(0).unwrap(), 0);
        assert_eq!(cumulative_subsidy_through(1).unwrap(), INITIAL_SUBSIDY);
        assert_eq!(
            cumulative_subsidy_through(HALVING_INTERVAL).unwrap(),
            HALVING_INTERVAL * INITIAL_SUBSIDY
        );
        assert_eq!(
            cumulative_subsidy_through(HALVING_INTERVAL + 1).unwrap(),
            HALVING_INTERVAL * INITIAL_SUBSIDY + INITIAL_SUBSIDY / 2
        );
        assert_eq!(cumulative_subsidy_through(u64::MAX).unwrap(), total);
    }
}
