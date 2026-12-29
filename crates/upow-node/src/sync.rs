//! Header-first sync engine, orphan/future pools, archive/pruned serving, and deep reorg replay
//!.
//!
//! Strict cheap pre-MHF validation order:
//! 1. Canonical 234 B decode (`BlockHeader::decode`).
//! 2. Version == 1, ChainID match.
//! 3. Dedup against known `headers` (and reject known `InvalidConsensus` immediately).
//! 4. Parent check: if missing -> `OrphanHeaderPool` (bounded, zero work credited);
//!    if parent `InvalidConsensus` -> mark rejected (never invoke MHF).
//! 5. Height == parent+1, branch-specific `header_branch_mtp_timestamps` + `median_time_past`,
//!    `expected_next_target`, local `check_local_future_drift` (`+7200 s` soft defer).
//! 6. ONLY THEN submit to global single-scratch `PowScheduler` -> `VerifiedHeaderToken`.
//! 7. Compute checked cumulative `U512` work locally -> `insert_verified_header`.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::Path;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use thiserror::Error;
use upow_consensus::{
    advance_daa_clock, check_local_future_drift, is_better_tip, median_time_past, ChainManifest,
    ChainReadView, ConsensusError, DaaClockState, FutureDriftVerdict, TipInfo,
};
use upow_crypto::block_id;
use upow_net::{NetMessage, NotFoundReason, PeerId, MAX_HEADERS_PER_MSG, MAX_LOCATOR_IDS};
use upow_pow::ConsensusPowScratch;
use upow_primitives::{Block, BlockHeader, Hash384, MAX_BLOCK_BYTES, PROTOCOL_VERSION, U512};
use upow_storage::{
    BlockSpool, ErrorClass, SqliteChainStore, StorageError, StorageProfile, ValidationOrigin,
    HEADER_STATUS_ACTIVE_VALIDATED, HEADER_STATUS_INVALID_CONSENSUS,
};

use crate::pow_scheduler::{PowPriority, PowScheduleError, PowScheduler};

pub const DEFAULT_MAX_ORPHANS_TOTAL: usize = 256;
pub const DEFAULT_MAX_ORPHANS_PER_PEER: usize = 32;
pub const DEFAULT_MAX_DEFERRED_TOTAL: usize = 256;
pub const DEFAULT_ORPHAN_TTL: Duration = Duration::from_secs(300);

#[derive(Debug, Error)]
pub enum SyncError {
    #[error("storage error: {0}")]
    Storage(#[from] StorageError),
    #[error("consensus error: {0}")]
    Consensus(#[from] ConsensusError),
    #[error("PoW scheduler error: {0}")]
    Pow(#[from] PowScheduleError),
    #[error("deep reorg requires archive replay from height {required_height} (pruned below {pruned_below})")]
    DeepReorgNeedsReplay {
        required_height: u64,
        pruned_below: u64,
        target_tip: Hash384,
    },
    #[error("archive replay error: {0}")]
    ArchiveReplay(String),
    #[error("quarantined or poisoned store cannot sync/serve")]
    StoreNotReady,
}

impl SyncError {
    /// Returns `true` ONLY for deterministic peer consensus violations that merit abuse scoring.
    /// Resource limits, storage I/O, soft-future drift, and pruning NEVER return `true`.
    pub fn is_peer_consensus_fault(&self) -> bool {
        match self {
            SyncError::Consensus(_) => true,
            SyncError::Pow(PowScheduleError::InvalidPow(_)) => true,
            SyncError::Storage(e) => e.classify() == ErrorClass::InvalidConsensus,
            _ => false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HeaderAdmitOutcome {
    AlreadyKnown,
    Verified {
        block_id: Hash384,
        height: u64,
        cum_work: U512,
        released_orphans: Vec<Hash384>,
    },
    Orphaned {
        block_id: Hash384,
        missing_parent: Hash384,
    },
    DeferredFuture {
        block_id: Hash384,
        drift_secs: u64,
    },
    RejectedBackpressure(&'static str),
    RejectedInvalid(String),
}

struct OrphanEntry {
    header: BlockHeader,
    source_peer: Option<PeerId>,
    inserted_at: Instant,
}

/// Bounded orphan header pool (zero chainwork credited).
pub struct OrphanHeaderPool {
    max_total: usize,
    max_per_peer: usize,
    ttl: Duration,
    entries: HashMap<Hash384, OrphanEntry>,
    by_parent: HashMap<Hash384, Vec<Hash384>>,
    per_peer: HashMap<PeerId, usize>,
    fifo: VecDeque<Hash384>,
}

impl OrphanHeaderPool {
    pub fn new(max_total: usize, max_per_peer: usize, ttl: Duration) -> Self {
        Self {
            max_total,
            max_per_peer,
            ttl,
            entries: HashMap::new(),
            by_parent: HashMap::new(),
            per_peer: HashMap::new(),
            fifo: VecDeque::new(),
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn evict_expired(&mut self, now: Instant) {
        while let Some(&front) = self.fifo.front() {
            let expired = self
                .entries
                .get(&front)
                .map(|e| now.saturating_duration_since(e.inserted_at) >= self.ttl)
                .unwrap_or(true);
            if !expired {
                break;
            }
            self.fifo.pop_front();
            self.remove_entry(&front);
        }
    }

    fn remove_entry(&mut self, bid: &Hash384) -> Option<OrphanEntry> {
        let entry = self.entries.remove(bid)?;
        if let Some(list) = self.by_parent.get_mut(&entry.header.parent_id) {
            list.retain(|x| x != bid);
            if list.is_empty() {
                self.by_parent.remove(&entry.header.parent_id);
            }
        }
        if let Some(p) = entry.source_peer {
            if let Some(c) = self.per_peer.get_mut(&p) {
                *c = c.saturating_sub(1);
                if *c == 0 {
                    self.per_peer.remove(&p);
                }
            }
        }
        Some(entry)
    }

    pub fn insert(
        &mut self,
        bid: Hash384,
        header: BlockHeader,
        source_peer: Option<PeerId>,
        now: Instant,
    ) -> Result<(), &'static str> {
        self.evict_expired(now);
        if self.entries.contains_key(&bid) {
            return Ok(());
        }
        if let Some(p) = source_peer {
            if self.per_peer.get(&p).copied().unwrap_or(0) >= self.max_per_peer {
                return Err("orphan_peer_quota");
            }
        }
        if self.entries.len() >= self.max_total {
            // Evict oldest orphan to stay strictly bounded.
            while let Some(oldest) = self.fifo.pop_front() {
                if self.remove_entry(&oldest).is_some() {
                    break;
                }
            }
        }
        let parent = header.parent_id;
        self.entries.insert(
            bid,
            OrphanEntry {
                header,
                source_peer,
                inserted_at: now,
            },
        );
        self.by_parent.entry(parent).or_default().push(bid);
        if let Some(p) = source_peer {
            *self.per_peer.entry(p).or_insert(0) += 1;
        }
        self.fifo.push_back(bid);
        Ok(())
    }

    pub fn take_children(&mut self, parent_id: &Hash384) -> Vec<(BlockHeader, Option<PeerId>)> {
        let Some(ids) = self.by_parent.remove(parent_id) else {
            return Vec::new();
        };
        let mut out = Vec::with_capacity(ids.len());
        for bid in ids {
            if let Some(entry) = self.remove_entry(&bid) {
                out.push((entry.header, entry.source_peer));
            }
        }
        out
    }
}

/// Bounded soft-future pool for headers whose timestamp exceeds local clock by >7200 s.
pub struct DeferredFuturePool {
    max_total: usize,
    entries: BTreeMap<Hash384, (BlockHeader, Option<PeerId>)>,
}

impl DeferredFuturePool {
    pub fn new(max_total: usize) -> Self {
        Self {
            max_total,
            entries: BTreeMap::new(),
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn insert(&mut self, bid: Hash384, hdr: BlockHeader, peer: Option<PeerId>) -> bool {
        if self.entries.contains_key(&bid) {
            return true;
        }
        if self.entries.len() >= self.max_total {
            return false;
        }
        self.entries.insert(bid, (hdr, peer));
        true
    }

    pub fn drain_ready(&mut self, local_unix_now: u64) -> Vec<(BlockHeader, Option<PeerId>)> {
        let ready_ids: Vec<Hash384> = self
            .entries
            .iter()
            .filter(|(_, (h, _))| {
                check_local_future_drift(h.timestamp, local_unix_now) == FutureDriftVerdict::Accept
            })
            .map(|(k, _)| *k)
            .collect();
        let mut out = Vec::with_capacity(ready_ids.len());
        for id in ready_ids {
            if let Some(v) = self.entries.remove(&id) {
                out.push(v);
            }
        }
        out
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BodySyncPlan {
    AlreadySynced,
    NeedBodies {
        common_ancestor_height: u64,
        candidate_tip: TipInfo,
        branch_block_ids: Vec<Hash384>,
        missing_block_ids: Vec<Hash384>,
        is_reorg: bool,
    },
    DeepReorgNeedsReplay {
        required_height: u64,
        pruned_below: u64,
        candidate_tip: TipInfo,
        full_chain_ids: Vec<Hash384>,
        missing_block_ids: Vec<Hash384>,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TipSummaryJson {
    pub id: String,
    pub height: u64,
    pub timestamp: u64,
    pub work_hex: String,
}

impl From<&TipInfo> for TipSummaryJson {
    fn from(t: &TipInfo) -> Self {
        Self {
            id: t.block_id.to_hex(),
            height: t.height,
            timestamp: t.timestamp,
            work_hex: hex::encode(t.work.to_be_bytes_64()),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SyncStatus {
    pub active_tip: TipSummaryJson,
    pub candidate_header_tip: Option<TipSummaryJson>,
    pub validation_origin: String,
    pub archive_enabled: bool,
    pub pruned_below_height: u64,
    pub orphan_count: usize,
    pub deferred_future_count: usize,
    pub spool_used_bytes: u64,
    pub spool_max_bytes: u64,
    pub state_version: u64,
    pub storage_revision: u64,
    pub poisoned: bool,
    pub last_error: Option<String>,
}

pub struct SyncEngine {
    verified: HashMap<Hash384, upow_pow::VerifiedHeaderToken>,
    verified_order: VecDeque<Hash384>,
    pub manifest: ChainManifest,
    pub archive_enabled: bool,
    pub orphans: OrphanHeaderPool,
    pub deferred_future: DeferredFuturePool,
    pub released_orphan_headers: VecDeque<(BlockHeader, Option<PeerId>)>,
    pub last_error: Option<String>,
}

impl SyncEngine {
    pub fn new(manifest: ChainManifest, archive_enabled: bool) -> Self {
        Self {
            verified: HashMap::new(),
            verified_order: VecDeque::new(),
            manifest,
            archive_enabled,
            orphans: OrphanHeaderPool::new(
                DEFAULT_MAX_ORPHANS_TOTAL,
                DEFAULT_MAX_ORPHANS_PER_PEER,
                DEFAULT_ORPHAN_TTL,
            ),
            deferred_future: DeferredFuturePool::new(DEFAULT_MAX_DEFERRED_TOTAL),
            released_orphan_headers: VecDeque::new(),
            last_error: None,
        }
    }

    pub fn status(&self, store: &SqliteChainStore, spool: &BlockSpool) -> SyncStatus {
        let active_tip = store.tip().clone();
        let cand = store.best_verified_header_tip().ok().flatten();
        SyncStatus {
            active_tip: TipSummaryJson::from(&active_tip),
            candidate_header_tip: cand.as_ref().map(TipSummaryJson::from),
            validation_origin: store.validation_origin().as_str().to_string(),
            archive_enabled: self.archive_enabled,
            pruned_below_height: store.pruned_below_height(),
            orphan_count: self.orphans.len(),
            deferred_future_count: self.deferred_future.len(),
            spool_used_bytes: spool.used_bytes(),
            spool_max_bytes: spool.max_bytes(),
            state_version: store.state_version(),
            storage_revision: store.storage_revision(),
            poisoned: store.is_poisoned(),
            last_error: self.last_error.clone(),
        }
    }

    /// Cheap pre-MHF validation followed by single-scratch `PowScheduler` verification.
    /// NEVER allocates 128 MiB Argon2d for wrong-network, malformed, orphan, bad-MTP, bad-target,
    /// or soft-future headers!
    pub fn admit_header(
        &mut self,
        store: &SqliteChainStore,
        scheduler: &PowScheduler,
        header: BlockHeader,
        source_peer: Option<PeerId>,
        local_unix_now: u64,
        priority: PowPriority,
    ) -> Result<HeaderAdmitOutcome, SyncError> {
        let raw = header
            .encode_checked()
            .map_err(|e| SyncError::Consensus(ConsensusError::Codec(e.to_string())))?;
        let canon = BlockHeader::decode(&raw)
            .map_err(|e| SyncError::Consensus(ConsensusError::Codec(e.to_string())))?;
        if canon.version != PROTOCOL_VERSION {
            return Err(SyncError::Consensus(ConsensusError::WrongVersion(
                canon.version,
            )));
        }
        if canon.chain_id != self.manifest.chain_id {
            return Err(SyncError::Consensus(ConsensusError::WrongChainId));
        }

        let bid = block_id(&raw);
        if let Some(existing) = store.get_header_info(&bid)? {
            if existing.status == HEADER_STATUS_INVALID_CONSENSUS {
                return Ok(HeaderAdmitOutcome::RejectedInvalid(
                    "known_invalid_consensus".into(),
                ));
            }
            return Ok(HeaderAdmitOutcome::AlreadyKnown);
        }

        let Some(parent_info) = store.get_header_info(&canon.parent_id)? else {
            return match self.orphans.insert(bid, canon, source_peer, Instant::now()) {
                Ok(()) => Ok(HeaderAdmitOutcome::Orphaned {
                    block_id: bid,
                    missing_parent: canon.parent_id,
                }),
                Err(reason) => Ok(HeaderAdmitOutcome::RejectedBackpressure(reason)),
            };
        };

        if parent_info.status == HEADER_STATUS_INVALID_CONSENSUS {
            return Ok(HeaderAdmitOutcome::RejectedInvalid(
                "invalid_parent_consensus".into(),
            ));
        }

        let expected_h = parent_info
            .header
            .height
            .checked_add(1)
            .ok_or(SyncError::Consensus(ConsensusError::AmountOverflow))?;
        if canon.height != expected_h {
            return Err(SyncError::Consensus(ConsensusError::HeightMismatch {
                expected: expected_h,
                got: canon.height,
            }));
        }

        let branch_ts = store.header_branch_mtp_timestamps(&canon.parent_id)?;
        let mtp = median_time_past(&branch_ts)?;
        if canon.timestamp <= mtp {
            return Err(SyncError::Consensus(ConsensusError::TimestampTooOld {
                ts: canon.timestamp,
                mtp,
            }));
        }

        let parent_tip = TipInfo {
            block_id: parent_info.block_id,
            height: parent_info.header.height,
            timestamp: parent_info.header.timestamp,
            work: parent_info.cum_work,
            daa_clock: parent_info.daa_clock,
        };
        let exp_target = self
            .manifest
            .expected_next_target(expected_h, &parent_tip);
        if canon.target != exp_target || !exp_target.is_valid_within(&self.manifest.pow_limit) {
            return Err(SyncError::Consensus(ConsensusError::TargetMismatch));
        }

        if let FutureDriftVerdict::SoftDefer { drift_secs } =
            check_local_future_drift(canon.timestamp, local_unix_now)
        {
            if !self.deferred_future.insert(bid, canon, source_peer) {
                return Ok(HeaderAdmitOutcome::RejectedBackpressure(
                    "deferred_future_pool_full",
                ));
            }
            return Ok(HeaderAdmitOutcome::DeferredFuture {
                block_id: bid,
                drift_secs,
            });
        }

        // Only now pay the 128 MiB Argon2d verification cost on the PoW scheduler!
        let token = match scheduler.verify_header_blocking(
            canon,
            exp_target,
            self.manifest.pow_limit,
            self.manifest.chain_id,
            priority,
            source_peer,
        ) {
            Ok(t) => t,
            Err(PowScheduleError::QueueFull { .. }) => {
                return Ok(HeaderAdmitOutcome::RejectedBackpressure("pow_queue_full"))
            }
            Err(PowScheduleError::PeerRateLimited) => {
                return Ok(HeaderAdmitOutcome::RejectedBackpressure("pow_rate_limited"))
            }
            Err(e) => return Err(SyncError::Pow(e)),
        };

        let bw = exp_target
            .block_work()
            .ok_or(SyncError::Consensus(ConsensusError::TargetMismatch))?;
        let cum_work = parent_info
            .cum_work
            .checked_add(bw)
            .ok_or(SyncError::Consensus(ConsensusError::AmountOverflow))?;
        let mut mined_ts = store.header_branch_mined_timestamps(&canon.parent_id)?;
        mined_ts.push(canon.timestamp);
        if mined_ts.len() > upow_primitives::MTP_WINDOW {
            let drop_n = mined_ts.len() - upow_primitives::MTP_WINDOW;
            mined_ts.drain(0..drop_n);
        }
        let next_daa_clock = if self.manifest.uses_daa03 {
            advance_daa_clock(
                expected_h,
                parent_info.daa_clock,
                &mined_ts,
                self.manifest.daa_max_mtp_step_secs,
            )?
        } else {
            DaaClockState::GENESIS
        };
        store.insert_verified_header(&token, cum_work, next_daa_clock)?;
        if self.verified.insert(bid, token).is_none() {
            self.verified_order.push_back(bid);
        }
        while self.verified_order.len() > 4096 {
            if let Some(expired) = self.verified_order.pop_front() {
                self.verified.remove(&expired);
            }
        }

        // Preserve full orphan BlockHeaders so callers actually re-admit released children (O02)!
        let taken = self.orphans.take_children(&bid);
        let mut released = Vec::with_capacity(taken.len());
        for (h, p) in taken {
            released.push(block_id(&h.encode()));
            if self.released_orphan_headers.len() < DEFAULT_MAX_ORPHANS_TOTAL {
                self.released_orphan_headers.push_back((h, p));
            }
        }

        Ok(HeaderAdmitOutcome::Verified {
            block_id: bid,
            height: expected_h,
            cum_work,
            released_orphans: released,
        })
    }

    /// Plans which block bodies are needed to catch up to the best verified header tip.
    pub fn plan_body_sync(
        &self,
        store: &SqliteChainStore,
        spool: &BlockSpool,
        max_branch_depth: usize,
    ) -> Result<BodySyncPlan, SyncError> {
        let active_tip = store.tip().clone();
        let Some(best_hdr) = store.best_verified_header_tip()? else {
            return Ok(BodySyncPlan::AlreadySynced);
        };
        if !is_better_tip(&best_hdr, &active_tip) {
            return Ok(BodySyncPlan::AlreadySynced);
        }
        let (common_h, mut branch) =
            store.find_branch_prefix_from_active(&best_hdr.block_id, max_branch_depth)?;
        if branch.is_empty() {
            return Ok(BodySyncPlan::AlreadySynced);
        }
        let is_reorg = common_h < active_tip.height;
        if is_reorg && common_h < store.pruned_below_height() {
            let (full_chain_ids, missing_block_ids) =
                Self::collect_deep_replay_ids(store, spool, &best_hdr.block_id)?;
            return Ok(BodySyncPlan::DeepReorgNeedsReplay {
                required_height: common_h + 1,
                pruned_below: store.pruned_below_height(),
                candidate_tip: best_hdr,
                full_chain_ids,
                missing_block_ids,
            });
        }
        if is_reorg {
            let mut winner = None;
            for (index, id) in branch.iter().enumerate() {
                let info = store
                    .get_header_info(id)?
                    .ok_or(StorageError::NotFound("header"))?;
                let tip = TipInfo {
                    block_id: *id,
                    height: info.header.height,
                    timestamp: info.header.timestamp,
                    work: info.cum_work,
                    daa_clock: info.daa_clock,
                };
                if is_better_tip(&tip, &active_tip) {
                    winner = Some(index + 1);
                    break;
                }
            }
            let Some(winning_len) = winner else {
                let (full_chain_ids, missing_block_ids) =
                    Self::collect_deep_replay_ids(store, spool, &best_hdr.block_id)?;
                return Ok(BodySyncPlan::DeepReorgNeedsReplay {
                    required_height: common_h + 1,
                    pruned_below: store.pruned_below_height(),
                    candidate_tip: best_hdr,
                    full_chain_ids,
                    missing_block_ids,
                });
            };
            branch.truncate(winning_len);
        }
        let mut missing = Vec::new();
        for id in &branch {
            if !spool.contains(id) && !store.has_block_body(id)? {
                missing.push(*id);
            }
        }
        Ok(BodySyncPlan::NeedBodies {
            common_ancestor_height: common_h,
            candidate_tip: best_hdr,
            branch_block_ids: branch,
            missing_block_ids: missing,
            is_reorg,
        })
    }

    fn collect_deep_replay_ids(
        store: &SqliteChainStore,
        spool: &BlockSpool,
        tip_id: &Hash384,
    ) -> Result<(Vec<Hash384>, Vec<Hash384>), SyncError> {
        let mut chain = Vec::new();
        let mut cur = *tip_id;
        loop {
            let Some(info) = store.get_header_info(&cur)? else {
                break;
            };
            if info.header.height == 0 {
                break;
            }
            chain.push(cur);
            cur = info.header.parent_id;
        }
        chain.reverse();
        let mut missing = Vec::new();
        for id in &chain {
            if !spool.contains(id) && !store.has_block_body(id)? {
                missing.push(*id);
            }
        }
        Ok((chain, missing))
    }

    /// Commits a ready spooled branch (either forward tip extension or atomic shallow reorg).
    /// Marks deterministic consensus failures `InvalidConsensus`; never marks I/O/spool/prune errors invalid.
    pub fn apply_spooled_branch(
        &mut self,
        store: &mut SqliteChainStore,
        spool: &BlockSpool,
        scheduler: &PowScheduler,
        common_ancestor_height: u64,
        branch_ids: &[Hash384],
        scratch: &mut ConsensusPowScratch,
    ) -> Result<TipInfo, SyncError> {
        if branch_ids.is_empty() {
            return Err(SyncError::Consensus(ConsensusError::EmptyReorgBranch));
        }
        if store.validation_origin() == ValidationOrigin::Quarantined || store.is_poisoned() {
            return Err(SyncError::StoreNotReady);
        }

        // Fast path: direct forward extension from active tip.
        if common_ancestor_height == store.tip().height {
            for (idx, bid) in branch_ids.iter().enumerate() {
                let blk = if spool.contains(bid) {
                    spool.read_block(bid)?
                } else {
                    let raw = store
                        .get_block_bytes(bid)?
                        .ok_or(StorageError::NotFound("branch_block_body"))?;
                    let block = Block::decode(&raw).map_err(StorageError::from)?;
                    if block_id(&block.header.encode()) != *bid {
                        return Err(StorageError::Corruption(
                            "retained branch block ID mismatch".into(),
                        )
                        .into());
                    }
                    block
                };
                let obs_now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .ok();
                let is_live = branch_ids.len() <= 2;
                let result = match self.verified.get(bid) {
                    Some(token) if token.header() == &blk.header => {
                        store.apply_verified_block_observed(&blk, token, obs_now, is_live)
                    }
                    _ => store.apply_block_observed(&blk, scratch, obs_now, is_live),
                };
                match result {
                    Ok(_) => {
                        spool.remove(bid);
                        scheduler.bump_mining_epoch();
                    }
                    Err(e) => {
                        // Never poison a valid header due to bad wire data, body mismatch, or local I/O (K01).
                        if e.classify() == ErrorClass::InvalidConsensus {
                            for bad_id in &branch_ids[idx..] {
                                let _ = store.mark_header_invalid_consensus(bad_id);
                                spool.remove(bad_id);
                            }
                        } else if matches!(
                            e,
                            StorageError::BodyMismatch | StorageError::Codec(_)
                        ) {
                            spool.remove(bid);
                        }
                        self.last_error = Some(e.to_string());
                        return Err(SyncError::Storage(e));
                    }
                }
            }
            self.last_error = None;
            return Ok(store.tip().clone());
        }

        // Shallow reorg path: atomic streaming SQLite transition from bounded disk spool.
        match store.reorg_from_spool(common_ancestor_height, branch_ids, spool, scratch) {
            Ok(new_tip) => {
                for bid in branch_ids {
                    spool.remove(bid);
                }
                scheduler.bump_mining_epoch();
                self.last_error = None;
                Ok(new_tip)
            }
            Err(StorageError::UndoPruned {
                required_height,
                pruned_below,
            }) => Err(SyncError::DeepReorgNeedsReplay {
                required_height,
                pruned_below,
                target_tip: *branch_ids.last().unwrap(),
            }),
            Err(e) => {
                if e.classify() == ErrorClass::InvalidConsensus {
                    for bad_id in branch_ids {
                        let _ = store.mark_header_invalid_consensus(bad_id);
                        spool.remove(bad_id);
                    }
                }
                self.last_error = Some(e.to_string());
                Err(SyncError::Storage(e))
            }
        }
    }

    /// Serves `GetHeaders` strictly from locally verified canonical headers (`<= 64` headers).
    pub fn serve_get_headers(
        &self,
        store: &SqliteChainStore,
        locator: &[Hash384],
        stop_id: Hash384,
    ) -> Result<NetMessage, SyncError> {
        if locator.len() > MAX_LOCATOR_IDS {
            return Err(SyncError::Consensus(ConsensusError::BlockLimitExceeded(
                "locator",
            )));
        }
        let mut start_h = 0u64;
        for id in locator {
            if let Some(info) = store.get_header_info(id)? {
                if info.status == HEADER_STATUS_ACTIVE_VALIDATED {
                    if let Some(aid) = store.get_active_block_id_at(info.header.height)? {
                        if aid == *id {
                            start_h = info.header.height;
                            break;
                        }
                    }
                }
            }
        }
        let mut headers = Vec::new();
        let tip_h = store.tip().height;
        let mut h = start_h.saturating_add(1);
        while h <= tip_h && headers.len() < MAX_HEADERS_PER_MSG {
            let Some(bid) = store.get_active_block_id_at(h)? else {
                break;
            };
            let Some(info) = store.get_header_info(&bid)? else {
                break;
            };
            headers.push(info.header);
            if stop_id != Hash384::ZERO && bid == stop_id {
                break;
            }
            h += 1;
        }
        Ok(NetMessage::Headers(headers))
    }

    /// Serves `GetBlock` accurately distinguishing retained blocks, pruned blocks (`Pruned`),
    /// and unknown IDs (`Unknown`).
    pub fn serve_get_block(
        &self,
        store: &SqliteChainStore,
        bid: &Hash384,
    ) -> Result<NetMessage, SyncError> {
        if store.validation_origin() == ValidationOrigin::Quarantined || store.is_poisoned() {
            return Ok(NetMessage::NotFound {
                reason: NotFoundReason::Busy,
                id: *bid,
                retry_after_ms: 1000,
            });
        }
        if let Some(raw) = store.get_block_bytes(bid)? {
            if raw.len() > MAX_BLOCK_BYTES {
                return Err(SyncError::Storage(StorageError::Corruption(
                    "stored block exceeds MAX_BLOCK_BYTES".into(),
                )));
            }
            return Ok(NetMessage::Block {
                block_id: *bid,
                raw_block: raw,
            });
        }
        if store.is_block_pruned(bid)? {
            return Ok(NetMessage::NotFound {
                reason: NotFoundReason::Pruned,
                id: *bid,
                retry_after_ms: 0,
            });
        }
        Ok(NetMessage::NotFound {
            reason: NotFoundReason::Unknown,
            id: *bid,
            retry_after_ms: 0,
        })
    }
}

/// Deep reorg recovery (`UndoPruned -> NeedsReplay`):
/// Builds a brand-new isolated DB from canonical genesis, validates every real block fetched
/// from `fetch_block`, compares verified cumulative work against the caller's old tip, and
/// closes/promotes safely without modifying the existing DB until verification succeeds.
pub fn replay_deep_reorg_from_archive<F>(
    staging_parent: &Path,
    profile: StorageProfile,
    owner_index_enabled: bool,
    old_tip: &TipInfo,
    target_height: u64,
    mut fetch_block: F,
    scratch: &mut ConsensusPowScratch,
) -> Result<(tempfile::TempDir, TipInfo, Hash384), SyncError>
where
    F: FnMut(u64) -> Result<Block, SyncError>,
{
    let stage = tempfile::Builder::new()
        .prefix("upow-deep-replay-")
        .tempdir_in(staging_parent)
        .map_err(|e| SyncError::ArchiveReplay(e.to_string()))?;
    let db_path = stage.path().join("chain.db");
    let mut staged = SqliteChainStore::open_pilot(&db_path, profile, owner_index_enabled)?;
    for h in 1..=target_height {
        let blk = fetch_block(h)?;
        staged.apply_block(&blk, scratch)?;
    }
    let new_tip = staged.tip().clone();
    if !is_better_tip(&new_tip, old_tip) {
        return Err(SyncError::Consensus(ConsensusError::ForkChoiceRejected));
    }
    let fp = staged.compute_state_fingerprint()?;
    staged.checkpoint_wal()?;
    drop(staged);
    Ok((stage, new_tip, fp))
}
