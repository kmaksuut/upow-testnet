//! Local PPLNS accounting. Direct outputs use exact verified work and no unfunded credit.
//! The window is independently bounded by work and a hard record limit.
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::io::{Read, Write};
use std::path::Path;

use serde::{Deserialize, Serialize};
use thiserror::Error;
use upow_crypto::{block_id, sha3_384};
use upow_pow::{evaluate_consensus_header_pow, ConsensusPowScratch, PowEvaluation};
use upow_primitives::{
    BlockHeader, Hash256, Hash384, Target256, TxOutput, MAX_COINBASE_OUTPUTS, U512,
};

pub const P2POOL_STATE_SCHEMA_VERSION: u32 = 2;

/// Policy for shares whose proportional payout falls below `min_payout_atomic` (O17).
/// Economic decision between carry-forward and redistribution must be explicitly reviewed
/// before enabling any pooled payout service for third-party miners.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DustPayoutPolicy {
    /// Legacy wire name. A positive threshold is rejected by the server.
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
    /// Cumulative work budget, measured in expected attempts.
    pub window_work: u64,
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
            window_work: 120_000_000,
            target_share_spacing_secs: 10,
            min_share_target: Target256::POW_LIMIT,
            max_shares_per_source_per_min: 60,
            min_payout_atomic: 0,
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
    #[error(
        "invalid share target (must be within pow_limit, <= min_share_target, >= main_target)"
    )]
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
    pub work_weight: U512,
    pub network_target: Target256,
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
    #[serde(default)]
    network_target_hex: String,
    timestamp: u64,
    is_main_block: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PersistedPolicy {
    #[serde(default)]
    window_work: u64,
    #[serde(default)]
    min_share_target_hex: String,
    #[serde(default)]
    target_share_spacing_secs: u64,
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
    owner_weights: BTreeMap<Hash384, U512>,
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
        cfg.pplns_window_shares = cfg.pplns_window_shares.clamp(1, 16384);
        cfg.window_work = cfg.window_work.max(1);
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
        if self.window.is_empty() {
            return None;
        }
        for entry in self.window.iter().rev() {
            if entry.is_main_block {
                return Some(work * 100.0);
            }
            let observed = if entry.network_target.0 == [0; 32] {
                *target
            } else {
                entry.network_target
            };
            work += display_work(entry.work_weight) / display_work(observed.block_work()?);
        }
        if self.total_shares_accepted > self.window.len() as u64 {
            return None;
        }
        Some(work * 100.0)
    }

    /// Sum verified work over the retained sample, excluding the partial first interval.
    pub fn sampled_hashrate(&self, now: u64) -> Option<f64> {
        let first = self.window.front()?.timestamp;
        if self.window.len() < 2 || first >= now {
            return None;
        }
        let work: f64 = self
            .window
            .iter()
            .skip(1)
            .map(|s| display_work(s.work_weight))
            .sum();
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
                work_weight_str: hex::encode(r.work_weight.to_be_bytes_64()),
                network_target_hex: hex::encode(r.network_target.0),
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
                window_work: self.cfg.window_work,
                min_share_target_hex: hex::encode(self.cfg.min_share_target.0),
                target_share_spacing_secs: self.cfg.target_share_spacing_secs,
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
    pub fn write_state_atomic(
        path: &Path,
        state: &PersistedP2PoolState,
    ) -> Result<(), P2PoolError> {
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
        if !path
            .try_exists()
            .map_err(|e| P2PoolError::Persistence(e.to_string()))?
        {
            return Ok(LoadOutcome::Fresh);
        }
        let mut raw = Vec::new();
        std::fs::File::open(path)
            .and_then(|file| file.take(32 * 1024 * 1024 + 1).read_to_end(&mut raw))
            .map_err(|e| P2PoolError::StateIncompatible(format!("read failed: {e}")))?;
        if raw.len() > 32 * 1024 * 1024 {
            return Err(P2PoolError::StateIncompatible(
                "state file exceeds 32 MiB".into(),
            ));
        }
        let env: PersistedP2PoolEnvelope = serde_json::from_slice(&raw)
            .map_err(|e| P2PoolError::StateIncompatible(format!("envelope parse failed: {e}")))?;
        if sha3_384(env.payload_json.as_bytes()).to_hex() != env.sha3_384_hex {
            return Err(P2PoolError::StateIncompatible(
                "SHA3-384 integrity mismatch".into(),
            ));
        }
        let state: PersistedP2PoolState = serde_json::from_str(&env.payload_json)
            .map_err(|e| P2PoolError::StateIncompatible(format!("payload parse failed: {e}")))?;
        if !matches!(state.schema_version, 1 | P2POOL_STATE_SCHEMA_VERSION) {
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
        let mut restored = Self::new(self.cfg.clone());
        restored.restore_checked(state)?;
        *self = restored;
        Ok(())
    }

    fn restore_checked(&mut self, state: PersistedP2PoolState) -> Result<(), P2PoolError> {
        let policy = &state.policy;
        let legacy = state.schema_version == 1;
        if state.pool_id != self.cfg.pool_id
            || (!legacy && state.schema_version != P2POOL_STATE_SCHEMA_VERSION)
            || policy.min_payout_atomic != self.cfg.min_payout_atomic
            || policy.max_payout_outputs != self.cfg.max_payout_outputs
            || policy.pplns_window_shares != self.cfg.pplns_window_shares
            || policy.dust_policy != self.cfg.dust_policy
            || !state.deferred_credit_atomic.is_empty()
            || state.window.len() > self.cfg.pplns_window_shares
            || state.window.len() as u64 > state.total_shares_accepted
            || state.total_shares_accepted != state.sequence
            || state.main_blocks_found > state.total_shares_accepted
            || (!legacy
                && (policy.window_work != self.cfg.window_work
                    || policy.min_share_target_hex != hex::encode(self.cfg.min_share_target.0)
                    || policy.target_share_spacing_secs != self.cfg.target_share_spacing_secs))
        {
            return Err(P2PoolError::StateIncompatible(
                "policy, sequence or credit mismatch".into(),
            ));
        }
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
            let st_arr: [u8; 32] = st_bytes.try_into().map_err(|_| {
                P2PoolError::StateIncompatible("share_target must be 32 bytes".into())
            })?;
            let target = Target256(st_arr);
            let work_weight = target.block_work().ok_or(P2PoolError::InvalidShareTarget)?;
            let network_target = if legacy {
                // Earlier files retained no network target. Exclude that portion from effort.
                Target256([0; 32])
            } else {
                Target256(
                    hex::decode(&r.network_target_hex)
                        .ok()
                        .and_then(|v| v.try_into().ok())
                        .ok_or_else(|| {
                            P2PoolError::StateIncompatible("bad network target".into())
                        })?,
                )
            };
            let valid_work = if legacy {
                r.work_weight_str.parse::<u128>().ok().is_some_and(|w| {
                    work_weight == U512([w as u64, (w >> 64) as u64, 0, 0, 0, 0, 0, 0])
                })
            } else {
                r.work_weight_str == hex::encode(work_weight.to_be_bytes_64())
            };
            if !valid_work
                || !target.is_valid_within(&self.cfg.min_share_target)
                || network_target.0 > target.0
                || !self.can_pay(&miner_owner)
            {
                return Err(P2PoolError::StateIncompatible(
                    "invalid share work or owner".into(),
                ));
            }
            if self.active_ids.contains(&share_id) {
                return Err(P2PoolError::StateIncompatible(
                    "duplicate share in persisted window".into(),
                ));
            }
            let rec = ShareRecord {
                share_id,
                parent_id,
                height: r.height,
                miner_owner,
                share_target: target,
                network_target,
                work_weight,
                timestamp: r.timestamp,
                is_main_block: r.is_main_block,
            };
            self.push_share_record_unchecked(rec);
        }

        if legacy
            && self
                .owner_weights
                .values()
                .fold(U512::ZERO, |a, w| a.checked_add(*w).unwrap())
                > U512::from_u64(self.cfg.window_work)
        {
            return Err(P2PoolError::StateIncompatible(
                "v1 window exceeds new work cap, restore backup and configure sufficient capacity"
                    .into(),
            ));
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
        if eval.block_id != share_id {
            return Err(P2PoolError::InvalidPow(
                "evaluation belongs to a different header".into(),
            ));
        }
        if !share_target.accepts_digest(&eval.digest) {
            return Err(P2PoolError::InvalidPow(
                "digest exceeds share_target".into(),
            ));
        }

        // Never accept work for a new beneficiary whose output would be truncated.
        if self.owner_weights.len() >= self.cfg.max_payout_outputs
            && !self.owner_weights.contains_key(&miner_owner)
        {
            return Err(P2PoolError::PayoutCapacity);
        }
        let work_weight = share_target
            .block_work()
            .ok_or(P2PoolError::InvalidShareTarget)?;
        let rec = ShareRecord {
            share_id,
            parent_id: header.parent_id,
            height: header.height,
            miner_owner,
            share_target,
            network_target: expected_main_target,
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
                    *w = w.wrapping_sub(rec.work_weight);
                    if w.is_zero() {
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
        let eval =
            evaluate_consensus_header_pow(header, &expected_main_target, &pow_limit, scratch)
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
        *self
            .owner_weights
            .entry(rec.miner_owner)
            .or_insert(U512::ZERO) = self
            .owner_weights
            .get(&rec.miner_owner)
            .copied()
            .unwrap_or(U512::ZERO)
            .checked_add(rec.work_weight)
            .expect("bounded window of 256-bit work");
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
                    *w = w.wrapping_sub(evicted.work_weight);
                    if w.is_zero() {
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
        if self.source_hits.len() >= MAX_RATE_SOURCES && !self.source_hits.contains_key(source_key)
        {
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

    pub(crate) fn has_capacity<'a>(
        &self,
        reserved: impl Iterator<Item = &'a Hash384>,
        owner: Hash384,
    ) -> bool {
        self.owner_weights
            .keys()
            .copied()
            .chain(reserved.copied())
            .chain([owner])
            .collect::<HashSet<_>>()
            .len()
            <= self.cfg.max_payout_outputs
    }

    pub fn can_pay(&self, owner: &Hash384) -> bool {
        self.owner_weights.len() < self.cfg.max_payout_outputs
            || self.owner_weights.contains_key(owner)
    }

    /// Cut the oldest record at the work boundary. Keep the full record for replay detection.
    pub fn window_weights(&self, fallback: Hash384) -> BTreeMap<Hash384, U512> {
        let mut budget = U512::from_u64(self.cfg.window_work);
        let mut weights = BTreeMap::new();
        for share in self.window.iter().rev() {
            if budget.is_zero() {
                break;
            }
            let credit = share.work_weight.min(budget);
            let entry = weights.entry(share.miner_owner).or_insert(U512::ZERO);
            *entry = entry
                .checked_add(credit)
                .expect("work bounded by window budget");
            budget = budget.wrapping_sub(credit);
        }
        if weights.is_empty() {
            weights.insert(fallback, U512::ONE);
        }
        weights
    }

    pub fn compute_template_payouts(
        &self,
        reward: u64,
        fallback: Hash384,
    ) -> (Vec<TxOutput>, BTreeMap<Hash384, u64>) {
        (
            allocate(reward, &self.window_weights(fallback)),
            BTreeMap::new(),
        )
    }

    pub fn compute_pplns_payouts(&self, reward: u64, fallback: Hash384) -> Vec<TxOutput> {
        self.compute_template_payouts(reward, fallback).0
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

fn display_work(value: U512) -> f64 {
    value
        .0
        .iter()
        .rev()
        .fold(0., |a, n| a * 18446744073709551616. + *n as f64)
}

/// Largest remainder allocation. Break ties by canonical owner bytes.
/// Only the display path uses floating point.
pub(crate) fn allocate(reward: u64, weights: &BTreeMap<Hash384, U512>) -> Vec<TxOutput> {
    if reward == 0 || weights.is_empty() {
        return Vec::new();
    }
    let total = weights
        .values()
        .fold(U512::ZERO, |a, w| a.checked_add(*w).expect("bounded work"));
    if total.is_zero() {
        return Vec::new();
    }
    let mut left = reward;
    let mut parts = Vec::with_capacity(weights.len());
    for (&owner, &w) in weights {
        let product = w.checked_mul_u64(reward).expect("bounded work times u64");
        let amount = product.div_exact_floor(total).0[0];
        let remainder = product.wrapping_sub(total.checked_mul_u64(amount).unwrap());
        left -= amount;
        parts.push((remainder, TxOutput { owner, amount }));
    }
    parts.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.owner.cmp(&b.1.owner)));
    for (_, out) in parts.iter_mut().take(left as usize) {
        out.amount += 1;
    }
    parts.sort_by_key(|(_, out)| out.owner);
    parts
        .into_iter()
        .filter_map(|(_, out)| (out.amount > 0).then_some(out))
        .collect()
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
