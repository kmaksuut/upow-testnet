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
