//! Bounded-memory decentralized P2Pool PPLNS sharechain accounting (`UPOW-DEVNET-0.8-A`).
//!
//! Guarantees:
//! - Strictly bounded RAM: sliding window (`<= pplns_window_shares`), evicted share IDs removed
//!   from dedup set, owner weight map purged when weight hits zero.
//! - Argon2d DoS protection: per-source sliding 60 s rate limit BEFORE hashing + minimum share
//!   target floor (`<= cfg.min_share_target` and `<= pow_limit` and `>= expected_main_target`).
//! - Dust protection: `min_payout_atomic` filters tiny outputs while preserving exact
//!   `sum(outputs) == total_reward` via `split_coinbase_reward_proportional`.
//! - Never requires holding a mutex during 128 MiB Argon2d hashing: callers may verify PoW first
//!   and pass the verified result into `admit_verified_share`.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

use thiserror::Error;
use upow_consensus::split_coinbase_reward_proportional;
use upow_crypto::block_id;
use upow_pow::{evaluate_consensus_header_pow, ConsensusPowScratch, PowEvaluation};
use upow_primitives::{
    BlockHeader, Hash256, Hash384, Target256, TxOutput, MAX_COINBASE_OUTPUTS, U512,
};

#[derive(Clone, Debug)]
pub struct P2PoolConfig {
    /// Maximum number of recent shares retained in the PPLNS window (~6 h at 10 s spacing).
    pub pplns_window_shares: usize,
    /// Target average interval between accepted pool shares.
    pub target_share_spacing_secs: u64,
    /// Easiest allowed share target (DoS floor; harder = smaller bytes).
    pub min_share_target: Target256,
    /// Maximum share submissions allowed per source key per sliding 60-second window.
    pub max_shares_per_source_per_min: u32,
    /// Minimum payout threshold per coinbase output to avoid PQ UTXO dust (e.g. `0.05 UPOW`).
    pub min_payout_atomic: u64,
    /// Maximum payout outputs included in a P2Pool coinbase (`1..=MAX_COINBASE_OUTPUTS`).
    pub max_payout_outputs: usize,
}

impl Default for P2PoolConfig {
    fn default() -> Self {
        Self {
            pplns_window_shares: 2_160,
            target_share_spacing_secs: 10,
            min_share_target: Target256::POW_LIMIT,
            max_shares_per_source_per_min: 60,
            min_payout_atomic: 5_000_000, // 0.05 UPOW
            max_payout_outputs: MAX_COINBASE_OUTPUTS,
        }
    }
}

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum P2PoolError {
    #[error("share rate limit exceeded for source")]
    RateLimited,
    #[error("invalid share target (must be within pow_limit, <= min_share_target, >= main_target)")]
    InvalidShareTarget,
    #[error("invalid share PoW: {0}")]
    InvalidPow(String),
    #[error("duplicate share")]
    DuplicateShare,
    #[error("invalid share timestamp")]
    TimestampInvalid,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShareRecord {
    pub share_id: Hash384,
    pub parent_id: Hash384,
    pub height: u64,
    pub miner_owner: Hash384,
    pub share_target: Target256,
    pub work_weight: u128,
    pub timestamp: u64,
    pub is_main_block: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShareAdmitResult {
    Accepted {
        share_id: Hash384,
        is_main_block: bool,
        window_len: usize,
        digest: Hash256,
    },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct P2PoolStats {
    pub window_len: usize,
    pub unique_miners: usize,
    pub total_shares_accepted: u64,
    pub main_blocks_found: u64,
    pub rejected_rate_limited: u64,
}

const MAX_RATE_SOURCES: usize = 4_096;

/// Bounded in-memory PPLNS sharechain engine.
pub struct P2PoolEngine {
    cfg: P2PoolConfig,
    window: VecDeque<ShareRecord>,
    active_ids: HashSet<Hash384>,
    owner_weights: BTreeMap<Hash384, u128>,
    source_hits: HashMap<String, VecDeque<u64>>,
    total_shares_accepted: u64,
    main_blocks_found: u64,
    rejected_rate_limited: u64,
}

impl P2PoolEngine {
    pub fn new(mut cfg: P2PoolConfig) -> Self {
        cfg.pplns_window_shares = cfg.pplns_window_shares.max(1);
        cfg.target_share_spacing_secs = cfg.target_share_spacing_secs.max(1);
        cfg.max_payout_outputs = cfg.max_payout_outputs.clamp(1, MAX_COINBASE_OUTPUTS);
        Self {
            cfg,
            window: VecDeque::new(),
            active_ids: HashSet::new(),
            owner_weights: BTreeMap::new(),
            source_hits: HashMap::new(),
            total_shares_accepted: 0,
            main_blocks_found: 0,
            rejected_rate_limited: 0,
        }
    }

    pub fn config(&self) -> &P2PoolConfig {
        &self.cfg
    }

    pub fn stats(&self) -> P2PoolStats {
        P2PoolStats {
            window_len: self.window.len(),
            unique_miners: self.owner_weights.len(),
            total_shares_accepted: self.total_shares_accepted,
            main_blocks_found: self.main_blocks_found,
            rejected_rate_limited: self.rejected_rate_limited,
        }
    }

    /// Cheap pre-PoW admission checks (rate limit, target bounds, deduplication).
    /// Call before running 128 MiB Argon2d so spam never burns CPU/memory.
    pub fn precheck_share(
        &mut self,
        header: &BlockHeader,
        share_target: Target256,
        expected_main_target: Target256,
        pow_limit: Target256,
        source_key: &str,
        now_unix: u64,
    ) -> Result<Hash384, P2PoolError> {
        if !self.check_rate_limit(source_key, now_unix) {
            self.rejected_rate_limited = self.rejected_rate_limited.saturating_add(1);
            return Err(P2PoolError::RateLimited);
        }
        if !share_target.is_valid_within(&pow_limit)
            || share_target.0 > self.cfg.min_share_target.0
            || share_target.0 < expected_main_target.0
        {
            return Err(P2PoolError::InvalidShareTarget);
        }
        if header.timestamp == 0 {
            return Err(P2PoolError::TimestampInvalid);
        }
        let share_id = block_id(&header.encode());
        if self.active_ids.contains(&share_id) {
            return Err(P2PoolError::DuplicateShare);
        }
        Ok(share_id)
    }

    /// Admits an already-evaluated share (allows releasing locks during 128 MiB Argon2d).
    pub fn admit_verified_share(
        &mut self,
        header: &BlockHeader,
        miner_owner: Hash384,
        share_target: Target256,
        expected_main_target: Target256,
        pow_limit: Target256,
        now_unix: u64,
        eval: &PowEvaluation,
    ) -> Result<ShareAdmitResult, P2PoolError> {
        if !share_target.is_valid_within(&pow_limit)
            || share_target.0 > self.cfg.min_share_target.0
            || share_target.0 < expected_main_target.0
        {
            return Err(P2PoolError::InvalidShareTarget);
        }
        let share_id = block_id(&header.encode());
        if self.active_ids.contains(&share_id) {
            return Err(P2PoolError::DuplicateShare);
        }
        if !share_target.accepts_digest(&eval.digest) {
            return Err(P2PoolError::InvalidPow("digest exceeds share_target".into()));
        }

        let work_weight = share_work_u128(&share_target);
        let rec = ShareRecord {
            share_id,
            parent_id: header.parent_id,
            height: header.height,
            miner_owner,
            share_target,
            work_weight,
            timestamp: now_unix,
            is_main_block: eval.accepted,
        };
        self.push_share_record(rec);
        Ok(ShareAdmitResult::Accepted {
            share_id,
            is_main_block: eval.accepted,
            window_len: self.window.len(),
            digest: eval.digest,
        })
    }

    /// Convenience single-call validator & admitter (runs 128 MiB Argon2d on `scratch`).
    #[allow(clippy::too_many_arguments)]
    pub fn admit_share_with_scratch(
        &mut self,
        header: &BlockHeader,
        miner_owner: Hash384,
        share_target: Target256,
        expected_main_target: Target256,
        pow_limit: Target256,
        source_key: &str,
        now_unix: u64,
        scratch: &mut ConsensusPowScratch,
    ) -> Result<ShareAdmitResult, P2PoolError> {
        let _sid = self.precheck_share(
            header,
            share_target,
            expected_main_target,
            pow_limit,
            source_key,
            now_unix,
        )?;
        let eval = evaluate_consensus_header_pow(header, &expected_main_target, &pow_limit, scratch)
            .map_err(|e| P2PoolError::InvalidPow(e.to_string()))?;
        self.admit_verified_share(
            header,
            miner_owner,
            share_target,
            expected_main_target,
            pow_limit,
            now_unix,
            &eval,
        )
    }

    fn push_share_record(&mut self, rec: ShareRecord) {
        self.active_ids.insert(rec.share_id);
        *self.owner_weights.entry(rec.miner_owner).or_insert(0) = self
            .owner_weights
            .get(&rec.miner_owner)
            .copied()
            .unwrap_or(0)
            .saturating_add(rec.work_weight);
        self.total_shares_accepted = self.total_shares_accepted.saturating_add(1);
        if rec.is_main_block {
            self.main_blocks_found = self.main_blocks_found.saturating_add(1);
        }
        self.window.push_back(rec);

        while self.window.len() > self.cfg.pplns_window_shares {
            if let Some(evicted) = self.window.pop_front() {
                self.active_ids.remove(&evicted.share_id);
                if let Some(w) = self.owner_weights.get_mut(&evicted.miner_owner) {
                    *w = w.saturating_sub(evicted.work_weight);
                    if *w == 0 {
                        self.owner_weights.remove(&evicted.miner_owner);
                    }
                }
            }
        }
    }

    fn check_rate_limit(&mut self, source_key: &str, now_unix: u64) -> bool {
        if self.cfg.max_shares_per_source_per_min == 0 {
            return false;
        }
        let cutoff = now_unix.saturating_sub(60);
        if self.source_hits.len() >= MAX_RATE_SOURCES && !self.source_hits.contains_key(source_key) {
            self.source_hits
                .retain(|_, q| q.back().is_some_and(|&ts| ts > cutoff));
            if self.source_hits.len() >= MAX_RATE_SOURCES {
                return false;
            }
        }
        let hits = self.source_hits.entry(source_key.to_string()).or_default();
        while hits.front().is_some_and(|&ts| ts <= cutoff) {
            hits.pop_front();
        }
        if hits.len() >= self.cfg.max_shares_per_source_per_min as usize {
            return false;
        }
        hits.push_back(now_unix);
        true
    }

    /// Converts current PPLNS owner weights into `(owner, u64_weight)` pairs safe for
    /// `build_mining_template_with_payouts`, falling back to `fallback_owner` when empty.
    pub fn pplns_weight_pairs(&self, fallback_owner: Hash384) -> Vec<(Hash384, u64)> {
        if self.owner_weights.is_empty() {
            return vec![(fallback_owner, 1)];
        }
        let max_w = self.owner_weights.values().copied().max().unwrap_or(1);
        let shift = if max_w > u128::from(u64::MAX) {
            let bits = 128 - max_w.leading_zeros();
            bits.saturating_sub(64)
        } else {
            0
        };
        let mut pairs: Vec<(Hash384, u64)> = self
            .owner_weights
            .iter()
            .filter_map(|(&owner, &w)| {
                let scaled = (w >> shift) as u64;
                if scaled > 0 {
                    Some((owner, scaled))
                } else {
                    None
                }
            })
            .collect();
        if pairs.is_empty() {
            pairs.push((fallback_owner, 1));
        }
        pairs.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0 .0.cmp(&b.0 .0)));
        pairs.truncate(self.cfg.max_payout_outputs);
        pairs
    }

    /// Computes exact, dust-filtered coinbase payout outputs summing strictly to `total_reward`.
    pub fn compute_pplns_payouts(&self, total_reward: u64, fallback_owner: Hash384) -> Vec<TxOutput> {
        if total_reward == 0 {
            return Vec::new();
        }
        let mut pairs = self.pplns_weight_pairs(fallback_owner);
        let mut payouts = split_coinbase_reward_proportional(total_reward, &pairs);
        if self.cfg.min_payout_atomic > 1 && payouts.len() > 1 {
            let min_amt = self.cfg.min_payout_atomic;
            let qualifying: Vec<Hash384> = payouts
                .iter()
                .filter(|o| o.amount >= min_amt)
                .map(|o| o.owner)
                .collect();
            if !qualifying.is_empty() && qualifying.len() < payouts.len() {
                let qset: HashSet<Hash384> = qualifying.into_iter().collect();
                pairs.retain(|(owner, _)| qset.contains(owner));
                payouts = split_coinbase_reward_proportional(total_reward, &pairs);
            }
        }
        if payouts.len() > self.cfg.max_payout_outputs {
            pairs.truncate(self.cfg.max_payout_outputs);
            payouts = split_coinbase_reward_proportional(total_reward, &pairs);
        }
        payouts
    }

    /// Smoothly estimates the next share target based on observed share spacing inside the window.
    /// Clamped strictly within `[expected_main_target, cfg.min_share_target]`.
    pub fn expected_share_target(&self, expected_main_target: Target256) -> Target256 {
        let min_t = expected_main_target;
        let max_t = self.cfg.min_share_target;
        if min_t.0 >= max_t.0 {
            return min_t;
        }
        if self.window.len() < 4 {
            return max_t;
        }
        let recent_count = self.window.len().min(32);
        let first = &self.window[self.window.len() - recent_count];
        let last = self.window.back().unwrap();
        let elapsed = last.timestamp.saturating_sub(first.timestamp).max(1);
        let ideal = self
            .cfg
            .target_share_spacing_secs
            .saturating_mul((recent_count as u64).saturating_sub(1).max(1));
        let raw = last.share_target.to_u512();
        let scaled = raw
            .checked_mul_u64(ideal)
            .map(|v| div_u512_by_u64(v, elapsed))
            .unwrap_or_else(|| max_t.to_u512());
        clamp_target_between(scaled, min_t, max_t)
    }
}

fn share_work_u128(target: &Target256) -> u128 {
    let Some(w) = target.block_work() else {
        return 1;
    };
    let bytes = w.to_be_bytes_64();
    let mut low = [0u8; 16];
    low.copy_from_slice(&bytes[48..64]);
    let has_high = bytes[..48].iter().any(|&b| b != 0);
    if has_high {
        u128::MAX
    } else {
        u128::from_be_bytes(low).max(1)
    }
}

fn div_u512_by_u64(v: U512, d: u64) -> U512 {
    if d <= 1 {
        return v;
    }
    let bytes = v.to_be_bytes_64();
    let mut out = [0u8; 64];
    let mut rem: u128 = 0;
    let den = u128::from(d);
    for (i, &b) in bytes.iter().enumerate() {
        let cur = (rem << 8) | u128::from(b);
        out[i] = (cur / den) as u8;
        rem = cur % den;
    }
    U512::from_be_bytes_64(&out)
}

pub(crate) fn clamp_target_between(raw: U512, min_t: Target256, max_t: Target256) -> Target256 {
    if raw.is_zero() {
        return min_t;
    }
    match raw.to_be_bytes_32_checked() {
        None => max_t,
        Some(b) => {
            let t = Target256(b);
            if t.0 < min_t.0 {
                min_t
            } else if t.0 > max_t.0 {
                max_t
            } else {
                t
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use upow_consensus::ChainManifest;
    use upow_primitives::INITIAL_SUBSIDY;

    #[test]
    fn p2pool_share_admission_dedup_rate_limit_and_target_floor() {
        let manifest = ChainManifest::devnet_08_a();
        let mut cfg = P2PoolConfig::default();
        cfg.max_shares_per_source_per_min = 2;
        let mut engine = P2PoolEngine::new(cfg);
        let mut scratch = ConsensusPowScratch::try_new_devnet().unwrap();

        let owner_a = Hash384([0x11; 48]);
        let mut hdr = BlockHeader {
            version: 1,
            chain_id: manifest.chain_id,
            height: 1,
            timestamp: manifest.genesis_timestamp + 10_000,
            parent_id: manifest.genesis_id,
            tx_root: Hash384([0xaa; 48]),
            witness_root: Hash384([0xbb; 48]),
            target: manifest.pow_limit,
            nonce: 0,
        };

        // Find a real valid Argon2d share at PowLimit
        let mut accepted = None;
        for nonce in 0..128u64 {
            hdr.nonce = nonce;
            let ev = evaluate_consensus_header_pow(
                &hdr,
                &manifest.pow_limit,
                &manifest.pow_limit,
                &mut scratch,
            )
            .unwrap();
            if ev.accepted {
                accepted = Some((hdr, ev));
                break;
            }
        }
        let (good_hdr, _good_ev) = accepted.expect("valid Argon2d share at PowLimit");
        let res = engine
            .admit_share_with_scratch(
                &good_hdr,
                owner_a,
                manifest.pow_limit,
                manifest.pow_limit,
                manifest.pow_limit,
                "peer-1",
                1_000,
                &mut scratch,
            )
            .unwrap();
        assert!(matches!(res, ShareAdmitResult::Accepted { is_main_block: true, window_len: 1, .. }));

        // Duplicate rejected
        let dup = engine.admit_share_with_scratch(
            &good_hdr,
            owner_a,
            manifest.pow_limit,
            manifest.pow_limit,
            manifest.pow_limit,
            "peer-1",
            1_001,
            &mut scratch,
        );
        assert_eq!(dup, Err(P2PoolError::DuplicateShare));

        // 3rd request from same source within 60 s triggers DoS rate limit
        let limited = engine.precheck_share(
            &good_hdr,
            manifest.pow_limit,
            manifest.pow_limit,
            manifest.pow_limit,
            "peer-1",
            1_002,
        );
        assert_eq!(limited, Err(P2PoolError::RateLimited));

        // Zero share target rejected
        let bad_t = engine.precheck_share(
            &good_hdr,
            Target256([0u8; 32]),
            manifest.pow_limit,
            manifest.pow_limit,
            "peer-2",
            1_003,
        );
        assert_eq!(bad_t, Err(P2PoolError::InvalidShareTarget));
    }

    #[test]
    fn p2pool_dust_filter_and_pplns_ring_eviction_preserve_exact_reward() {
        let mut cfg = P2PoolConfig::default();
        cfg.pplns_window_shares = 3;
        cfg.min_payout_atomic = 100;
        let mut engine = P2PoolEngine::new(cfg);

        let a = Hash384([0x01; 48]);
        let b = Hash384([0x02; 48]);
        let c = Hash384([0x03; 48]);

        let push = |eng: &mut P2PoolEngine, id: u8, owner: Hash384, w: u128| {
            eng.push_share_record(ShareRecord {
                share_id: Hash384([id; 48]),
                parent_id: Hash384::ZERO,
                height: 1,
                miner_owner: owner,
                share_target: Target256::POW_LIMIT,
                work_weight: w,
                timestamp: 100 + u64::from(id),
                is_main_block: false,
            });
        };

        // 3 shares: a=1000, b=1000, c=1 (dust when total_reward=1000)
        push(&mut engine, 1, a, 1000);
        push(&mut engine, 2, b, 1000);
        push(&mut engine, 3, c, 1);
        let payouts = engine.compute_pplns_payouts(1_000, a);
        assert_eq!(payouts.len(), 2, "tiny dust share c should be filtered out");
        let sum: u64 = payouts.iter().map(|o| o.amount).sum();
        assert_eq!(sum, 1_000);
        assert!(payouts.iter().all(|o| o.amount >= 100));

        // Push 2 more shares -> evicts share 1 (owner a) and share 2 (owner b)
        push(&mut engine, 4, c, 500);
        push(&mut engine, 5, c, 500);
        assert_eq!(engine.stats().window_len, 3);
        assert!(!engine.active_ids.contains(&Hash384([1; 48])));
        assert!(!engine.active_ids.contains(&Hash384([2; 48])));
        assert_eq!(engine.stats().unique_miners, 1);

        let all_c = engine.compute_pplns_payouts(INITIAL_SUBSIDY, a);
        assert_eq!(all_c.len(), 1);
        assert_eq!(all_c[0].owner, c);
        assert_eq!(all_c[0].amount, INITIAL_SUBSIDY);
    }
}
