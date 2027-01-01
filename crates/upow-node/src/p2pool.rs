//! Bounded-memory, durably persisted decentralized P2Pool PPLNS sharechain accounting (`UPOW-TESTNET-2`).
//!
//! Guarantees (K08, O17):
//! - Strictly bounded RAM: sliding window (`<= pplns_window_shares`), evicted share IDs removed
//!   from dedup set, owner weight map purged when weight hits zero.
//! - Durable atomic persistence (`p2pool-state-v1.json` with SHA3-384 integrity digest):
//!   restores exact share order, weights, dedup IDs, deferred below-threshold credits, chain ID,
//!   genesis ID, pool ID, and policy BEFORE advertising ready or issuing jobs (K08).
//! - Distinguishes brand-new pool (file absent) from corrupt/incompatible/wrong-chain state
//!   (explicit error — NEVER silently resets to fallback-only payout!).
//! - Single deterministic payout calculation (`compute_template_payouts`) honoring
//!   `min_payout_atomic` with explicit `DustPayoutPolicy::HoldAndCarryForward` (O17) so excluded
//!   miners' earned credit is preserved durably rather than silently discarded or reassigned.
//! - Argon2d DoS protection: per-source sliding 60 s rate limit BEFORE hashing.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::io::Write;
use std::path::Path;

use serde::{Deserialize, Serialize};
use thiserror::Error;
use upow_consensus::split_coinbase_reward_proportional;
use upow_crypto::{block_id, sha3_384};
use upow_pow::{evaluate_consensus_header_pow, ConsensusPowScratch, PowEvaluation};
use upow_primitives::{
    BlockHeader, Hash256, Hash384, Target256, TxOutput, MAX_COINBASE_OUTPUTS, U512,
};

pub const P2POOL_STATE_SCHEMA_VERSION: u32 = 1;

/// Policy for shares whose proportional payout falls below `min_payout_atomic` (O17).
/// Economic decision between carry-forward and redistribution must be explicitly reviewed
/// before enabling any pooled payout service for third-party miners.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DustPayoutPolicy {
    /// Holds below-threshold earned credit durably in `deferred_credit_atomic` until
    /// cumulative owed amount reaches `min_payout_atomic` (default; zero silent loss).
    HoldAndCarryForward,
}

impl Default for DustPayoutPolicy {
    fn default() -> Self {
        Self::HoldAndCarryForward
    }
}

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
    /// Policy for miners whose payout falls below `min_payout_atomic`.
    pub dust_policy: DustPayoutPolicy,
    /// Optional durable state identifier.
    pub pool_id: String,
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
            dust_policy: DustPayoutPolicy::HoldAndCarryForward,
            pool_id: "default-pool".to_string(),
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
    #[error("reward window has reached its payout address limit")]
    PayoutCapacity,
    #[error("duplicate share")]
    DuplicateShare,
    #[error("invalid share timestamp")]
    TimestampInvalid,
    #[error("pool persistence failed: {0}")]
    Persistence(String),
    #[error("pool state incompatible or corrupt: {0}")]
    StateIncompatible(String),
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

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PersistedShareRecord {
    share_id_hex: String,
    parent_id_hex: String,
    height: u64,
    miner_owner_hex: String,
    share_target_hex: String,
    work_weight_str: String,
    timestamp: u64,
    is_main_block: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PersistedPolicy {
    pplns_window_shares: usize,
    min_payout_atomic: u64,
    max_payout_outputs: usize,
    dust_policy: DustPayoutPolicy,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PersistedP2PoolState {
    pub schema_version: u32,
    pub chain_id_hex: String,
    pub genesis_id_hex: String,
    pub pool_id: String,
    pub sequence: u64,
    policy: PersistedPolicy,
    window: Vec<PersistedShareRecord>,
    deferred_credit_atomic: BTreeMap<String, String>,
    total_shares_accepted: u64,
    main_blocks_found: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PersistedP2PoolEnvelope {
    payload_json: String,
    sha3_384_hex: String,
}

/// Result of inspecting the pool's state file at startup (K08).
pub enum LoadOutcome {
    /// No state file exists yet; genuinely fresh pool.
    Fresh,
    /// Existing verified state restored.
    Restored(PersistedP2PoolState),
}

const MAX_RATE_SOURCES: usize = 4_096;

/// Bounded PPLNS sharechain engine with deterministic threshold payouts and atomic persistence.
#[derive(Clone)]
pub struct P2PoolEngine {
    cfg: P2PoolConfig,
    window: VecDeque<ShareRecord>,
    active_ids: HashSet<Hash384>,
    owner_weights: BTreeMap<Hash384, u128>,
    /// Earned amounts held for owners below `min_payout_atomic` (never silently discarded!).
    deferred_credit_atomic: BTreeMap<Hash384, u64>,
    source_hits: HashMap<String, VecDeque<u64>>,
    total_shares_accepted: u64,
    main_blocks_found: u64,
    rejected_rate_limited: u64,
    sequence: u64,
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
            deferred_credit_atomic: BTreeMap::new(),
            source_hits: HashMap::new(),
            total_shares_accepted: 0,
            main_blocks_found: 0,
            rejected_rate_limited: 0,
            sequence: 0,
        }
    }

    pub fn config(&self) -> &P2PoolConfig {
        &self.cfg
    }

    pub(crate) fn publish_accounting(&mut self, mut committed: Self) {
        // Session rate accounting may have advanced during the disk write.
        std::mem::swap(&mut committed.source_hits, &mut self.source_hits);
        committed.rejected_rate_limited = self.rejected_rate_limited;
        *self = committed;
    }

    pub fn sequence(&self) -> u64 {
        self.sequence
    }

    pub fn deferred_credit(&self, owner: &Hash384) -> u64 {
        self.deferred_credit_atomic.get(owner).copied().unwrap_or(0)
    }

    /// Estimate work since the last window candidate at the current template target.
    /// A truncated round cannot be reconstructed from the rolling ledger.
    pub fn current_round_effort_pct(&self, target: &Target256) -> Option<f64> {
        let mut work = 0.0;
        if self.window.is_empty() { return None; }
        for entry in self.window.iter().rev() {
            if entry.is_main_block { return Some(work * 100.0 / share_work_u128(target) as f64); }
            work += entry.work_weight as f64;
        }
        if self.total_shares_accepted > self.window.len() as u64 { return None; }
        Some(work * 100.0 / share_work_u128(target) as f64)
    }

    /// Sum verified work over the retained sample, excluding the partial first interval.
    pub fn sampled_hashrate(&self, now: u64) -> Option<f64> {
        let first = self.window.front()?.timestamp;
        if self.window.len() < 2 || first >= now { return None; }
        let work: f64 = self.window.iter().skip(1).map(|s| s.work_weight as f64).sum();
        Some(work / (now - first) as f64)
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

    /// Exports an immutable snapshot of the current PPLNS state for atomic persistence (K08).
    pub fn export_state(&self, chain_id: Hash256, genesis_id: Hash384) -> PersistedP2PoolState {
        let window = self
            .window
            .iter()
            .map(|r| PersistedShareRecord {
                share_id_hex: r.share_id.to_hex(),
                parent_id_hex: r.parent_id.to_hex(),
                height: r.height,
                miner_owner_hex: r.miner_owner.to_hex(),
                share_target_hex: hex::encode(r.share_target.0),
                work_weight_str: r.work_weight.to_string(),
                timestamp: r.timestamp,
                is_main_block: r.is_main_block,
            })
            .collect();
        let deferred_credit_atomic = self
            .deferred_credit_atomic
            .iter()
            .map(|(k, v)| (k.to_hex(), v.to_string()))
            .collect();
        PersistedP2PoolState {
            schema_version: P2POOL_STATE_SCHEMA_VERSION,
            chain_id_hex: chain_id.to_hex(),
            genesis_id_hex: genesis_id.to_hex(),
            pool_id: self.cfg.pool_id.clone(),
            sequence: self.sequence,
            policy: PersistedPolicy {
                pplns_window_shares: self.cfg.pplns_window_shares,
                min_payout_atomic: self.cfg.min_payout_atomic,
                max_payout_outputs: self.cfg.max_payout_outputs,
                dust_policy: self.cfg.dust_policy,
            },
            window,
            deferred_credit_atomic,
            total_shares_accepted: self.total_shares_accepted,
            main_blocks_found: self.main_blocks_found,
        }
    }

    /// Writes `state` atomically (`tmp` -> `sync_all` -> `rename`) with SHA3-384 integrity envelope.
    pub fn write_state_atomic(path: &Path, state: &PersistedP2PoolState) -> Result<(), P2PoolError> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| P2PoolError::Persistence(format!("create_dir_all failed: {e}")))?;
            }
        }
        let payload_json = serde_json::to_string(state)
            .map_err(|e| P2PoolError::Persistence(format!("serialize state failed: {e}")))?;
        let sha3_384_hex = sha3_384(payload_json.as_bytes()).to_hex();
        let bytes = serde_json::to_vec_pretty(&PersistedP2PoolEnvelope {
            payload_json,
            sha3_384_hex,
        })
        .map_err(|e| P2PoolError::Persistence(format!("serialize envelope failed: {e}")))?;
        let tmp = path.with_extension("json.tmp");
        {
            let mut f = std::fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .open(&tmp)
                .map_err(|e| P2PoolError::Persistence(format!("open tmp failed: {e}")))?;
            f.write_all(&bytes)
                .map_err(|e| P2PoolError::Persistence(format!("write tmp failed: {e}")))?;
            f.sync_all()
                .map_err(|e| P2PoolError::Persistence(format!("sync tmp failed: {e}")))?;
        }
        std::fs::rename(&tmp, path)
            .map_err(|e| P2PoolError::Persistence(format!("atomic rename failed: {e}")))?;
        Ok(())
    }

    /// Loads & validates a persisted state file, distinguishing genuinely fresh vs corrupt/incompatible.
    pub fn load_state_file(
        path: &Path,
        expected_chain_id: Hash256,
        expected_genesis_id: Hash384,
        expected_pool_id: &str,
    ) -> Result<LoadOutcome, P2PoolError> {
        if !path.exists() {
            return Ok(LoadOutcome::Fresh);
        }
        let raw = std::fs::read(path)
            .map_err(|e| P2PoolError::StateIncompatible(format!("read failed: {e}")))?;
        if raw.len() > 32 * 1024 * 1024 {
            return Err(P2PoolError::StateIncompatible("state file exceeds 32 MiB".into()));
        }
        let env: PersistedP2PoolEnvelope = serde_json::from_slice(&raw)
            .map_err(|e| P2PoolError::StateIncompatible(format!("envelope parse failed: {e}")))?;
        if sha3_384(env.payload_json.as_bytes()).to_hex() != env.sha3_384_hex {
            return Err(P2PoolError::StateIncompatible("SHA3-384 integrity mismatch".into()));
        }
        let state: PersistedP2PoolState = serde_json::from_str(&env.payload_json)
            .map_err(|e| P2PoolError::StateIncompatible(format!("payload parse failed: {e}")))?;
        if state.schema_version != P2POOL_STATE_SCHEMA_VERSION {
            return Err(P2PoolError::StateIncompatible(format!(
                "unsupported schema_version {}",
                state.schema_version
            )));
        }
        if state.chain_id_hex != expected_chain_id.to_hex() {
            return Err(P2PoolError::StateIncompatible("chain_id mismatch".into()));
        }
        if state.genesis_id_hex != expected_genesis_id.to_hex() {
            return Err(P2PoolError::StateIncompatible("genesis_id mismatch".into()));
        }
        if state.pool_id != expected_pool_id {
            return Err(P2PoolError::StateIncompatible(format!(
                "pool_id mismatch: got '{}', expected '{expected_pool_id}'",
                state.pool_id
            )));
        }
        Ok(LoadOutcome::Restored(state))
    }

    /// Restores a validated `PersistedP2PoolState` into a fresh engine preserving exact order & dedup.
    pub fn restore_from_state(&mut self, state: PersistedP2PoolState) -> Result<(), P2PoolError> {
        self.window.clear();
        self.active_ids.clear();
        self.owner_weights.clear();
        self.deferred_credit_atomic.clear();

        for r in state.window {
            let share_id = Hash384::from_hex(&r.share_id_hex)
                .map_err(|_| P2PoolError::StateIncompatible("bad share_id_hex".into()))?;
            let parent_id = Hash384::from_hex(&r.parent_id_hex)
                .map_err(|_| P2PoolError::StateIncompatible("bad parent_id_hex".into()))?;
            let miner_owner = Hash384::from_hex(&r.miner_owner_hex)
                .map_err(|_| P2PoolError::StateIncompatible("bad miner_owner_hex".into()))?;
            let st_bytes = hex::decode(&r.share_target_hex)
                .map_err(|_| P2PoolError::StateIncompatible("bad share_target_hex".into()))?;
            let st_arr: [u8; 32] = st_bytes
                .try_into()
                .map_err(|_| P2PoolError::StateIncompatible("share_target must be 32 bytes".into()))?;
            let work_weight: u128 = r
                .work_weight_str
                .parse()
                .map_err(|_| P2PoolError::StateIncompatible("bad work_weight_str".into()))?;
            if self.active_ids.contains(&share_id) {
                return Err(P2PoolError::StateIncompatible("duplicate share in persisted window".into()));
            }
            let rec = ShareRecord {
                share_id,
                parent_id,
                height: r.height,
                miner_owner,
                share_target: Target256(st_arr),
                work_weight,
                timestamp: r.timestamp,
                is_main_block: r.is_main_block,
            };
            self.push_share_record_unchecked(rec);
        }

        for (k_hex, v_str) in state.deferred_credit_atomic {
            let owner = Hash384::from_hex(&k_hex)
                .map_err(|_| P2PoolError::StateIncompatible("bad deferred owner hex".into()))?;
            let amt: u64 = v_str
                .parse()
                .map_err(|_| P2PoolError::StateIncompatible("bad deferred amount".into()))?;
            if amt > 0 {
                self.deferred_credit_atomic.insert(owner, amt);
            }
        }

        self.total_shares_accepted = state.total_shares_accepted;
        self.main_blocks_found = state.main_blocks_found;
        self.sequence = state.sequence;
        Ok(())
    }

    /// Cheap pre-PoW admission checks (rate limit, target bounds, deduplication).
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

        // Never accept work for a new beneficiary whose output would be truncated.
        if self.owner_weights.len() >= self.cfg.max_payout_outputs
            && !self.owner_weights.contains_key(&miner_owner)
        {
            return Err(P2PoolError::PayoutCapacity);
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

    /// Rolls back the most recent share if durable persistence failed before ShareAck (K08).
    pub fn rollback_share_by_id(&mut self, share_id: &Hash384) -> bool {
        if let Some(pos) = self.window.iter().position(|r| &r.share_id == share_id) {
            if let Some(rec) = self.window.remove(pos) {
                self.active_ids.remove(&rec.share_id);
                if let Some(w) = self.owner_weights.get_mut(&rec.miner_owner) {
                    *w = w.saturating_sub(rec.work_weight);
                    if *w == 0 {
                        self.owner_weights.remove(&rec.miner_owner);
                    }
                }
                self.total_shares_accepted = self.total_shares_accepted.saturating_sub(1);
                if rec.is_main_block {
                    self.main_blocks_found = self.main_blocks_found.saturating_sub(1);
                }
                self.sequence = self.sequence.saturating_sub(1);
                return true;
            }
        }
        false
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

    fn push_share_record_unchecked(&mut self, rec: ShareRecord) {
        self.active_ids.insert(rec.share_id);
        *self.owner_weights.entry(rec.miner_owner).or_insert(0) = self
            .owner_weights
            .get(&rec.miner_owner)
            .copied()
            .unwrap_or(0)
            .saturating_add(rec.work_weight);
        self.window.push_back(rec);
    }

    fn push_share_record(&mut self, rec: ShareRecord) {
        self.total_shares_accepted = self.total_shares_accepted.saturating_add(1);
        if rec.is_main_block {
            self.main_blocks_found = self.main_blocks_found.saturating_add(1);
        }
        self.sequence = self.sequence.saturating_add(1);
        self.push_share_record_unchecked(rec);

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

    /// Converts current PPLNS owner weights into raw `(owner, u64_weight)` pairs.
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

    /// Single deterministic payout calculation used by BOTH block template construction and
    /// helper inspection (O17).
    ///
    /// Returns `(coinbase_outputs, below_threshold_carried_credit)`:
    /// - Strictly enforces `sum(coinbase_outputs) == total_reward`.
    /// - Strictly enforces `coinbase_outputs.len() <= max_payout_outputs <= MAX_COINBASE_OUTPUTS`.
    /// - Preserves any owner whose raw share falls below `min_payout_atomic` in the returned
    ///   carry-forward map so earned credit is NEVER silently discarded or reassigned.
    /// - When NO owner meets `min_payout_atomic`, keeps the single highest-weight owner (or
    ///   fallback) so the coinbase stays valid and `sum == total_reward`.
    pub fn compute_template_payouts(
        &self,
        total_reward: u64,
        fallback_owner: Hash384,
    ) -> (Vec<TxOutput>, BTreeMap<Hash384, u64>) {
        if total_reward == 0 {
            return (Vec::new(), BTreeMap::new());
        }
        let pairs = self.pplns_weight_pairs(fallback_owner);
        let raw_payouts = split_coinbase_reward_proportional(total_reward, &pairs);
        let mut carried: BTreeMap<Hash384, u64> = BTreeMap::new();

        if self.cfg.min_payout_atomic <= 1 || raw_payouts.len() <= 1 {
            return (raw_payouts, carried);
        }

        let min_amt = self.cfg.min_payout_atomic;
        let qualifying: Vec<Hash384> = raw_payouts
            .iter()
            .filter(|o| o.amount >= min_amt)
            .map(|o| o.owner)
            .collect();

        if qualifying.is_empty() {
            // No owner individually meets threshold: pay the highest-weight owner deterministically.
            let top = pairs[0].0;
            return (vec![TxOutput { owner: top, amount: total_reward }], carried);
        }

        if qualifying.len() < raw_payouts.len() {
            let qset: HashSet<Hash384> = qualifying.into_iter().collect();
            for o in &raw_payouts {
                if !qset.contains(&o.owner) && o.amount > 0 {
                    *carried.entry(o.owner).or_insert(0) = carried
                        .get(&o.owner)
                        .copied()
                        .unwrap_or(0)
                        .saturating_add(o.amount);
                }
            }
            let filtered_pairs: Vec<(Hash384, u64)> = pairs
                .into_iter()
                .filter(|(owner, _)| qset.contains(owner))
                .collect();
            let final_payouts = split_coinbase_reward_proportional(total_reward, &filtered_pairs);
            return (final_payouts, carried);
        }

        (raw_payouts, carried)
    }

    /// Returns threshold-filtered weight pairs for `build_mining_template_with_payouts`,
    /// guaranteeing template payouts match `compute_template_payouts` (O17).
    pub fn template_weight_pairs_for_reward(
        &self,
        total_reward: u64,
        fallback_owner: Hash384,
    ) -> Vec<(Hash384, u64)> {
        let (payouts, _) = self.compute_template_payouts(total_reward, fallback_owner);
        if payouts.is_empty() {
            return vec![(fallback_owner, 1)];
        }
        payouts.into_iter().map(|o| (o.owner, o.amount)).collect()
    }

    /// Computes exact, threshold-filtered coinbase payout outputs summing strictly to `total_reward`.
    pub fn compute_pplns_payouts(&self, total_reward: u64, fallback_owner: Hash384) -> Vec<TxOutput> {
        self.compute_template_payouts(total_reward, fallback_owner).0
    }

    /// Records deferred carry-forward credits after a block is actually committed.
    pub fn record_deferred_credits(&mut self, credits: &BTreeMap<Hash384, u64>) {
        for (owner, amt) in credits {
            if *amt > 0 {
                *self.deferred_credit_atomic.entry(*owner).or_insert(0) = self
                    .deferred_credit_atomic
                    .get(owner)
                    .copied()
                    .unwrap_or(0)
                    .saturating_add(*amt);
            }
        }
    }

    /// Smoothly estimates the next share target based on observed share spacing inside the window.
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
            .checked_mul_u64(elapsed)
            .map(|v| div_u512_by_u64(v, ideal))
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
