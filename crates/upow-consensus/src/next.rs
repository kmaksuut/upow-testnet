//! Public testnet emission in uni. The default pilot build only previews it.
use upow_primitives::COIN;

pub const ERA: u64 = 525_960;
pub const FLOOR: u64 = 100 * COIN;
pub const TAIL_START: u64 = 4 * ERA + 1;
const REWARDS: [u64; 4] = [1000 * COIN, 500 * COIN, 250 * COIN, 125 * COIN];

pub fn subsidy(height: u64) -> u64 {
    if height == 0 {
        return 0;
    }
    match (height - 1) / ERA {
        i @ 0..=3 => REWARDS[i as usize],
        _ => FLOOR,
    }
}

pub fn issued(mut height: u64) -> u128 {
    let mut sum = 0u128;
    for reward in REWARDS {
        let count = height.min(ERA);
        sum += u128::from(count) * u128::from(reward);
        height -= count;
    }
    sum + u128::from(height) * u128::from(FLOOR)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn boundaries_and_large_heights() {
        assert_eq!(subsidy(0), 0);
        assert_eq!(issued(0), 0);
        for (era, coins) in [1000, 500, 250, 125, 100].into_iter().enumerate() {
            for h in [era as u64 * ERA + 1, (era as u64 + 1) * ERA] {
                assert_eq!(subsidy(h), coins * COIN);
                assert_eq!(issued(h) - issued(h - 1), u128::from(subsidy(h)));
            }
        }
        assert_eq!(issued(TAIL_START - 1), 986_175_000u128 * u128::from(COIN));
        assert_eq!(issued(u64::MAX) - issued(u64::MAX - 1), u128::from(FLOOR));
    }
}
