#![forbid(unsafe_code)]

//! Bounded Mempool v2 with unconfirmed chaining & strict fee-bump RBF (`UPOW-TESTNET-2`).
//!
//! Security & design rules:
//! - Reuses `upow_consensus::validate_normal_tx_against_view` (ZERO duplicated consensus rules).
//! - Allows bounded unconfirmed chaining (up to `MAX_ANCESTOR_COUNT` / `MAX_DESCENDANT_COUNT` = 25
//!   and `MAX_PACKAGE_BYTES` = 1 MiB) over a `MempoolUtxoView` overlay at prospective `tip.height + 1`.
//! - Rejects coinbase transactions and enforces Strict Fee-Bump Only RBF: conflicting spends are
//!   only accepted when they have no unconfirmed children, preserve every non-sender recipient output
//!   and burn amount, include all existing inputs, and bump fee by at least `RBF_MIN_FEE_BUMP_PCT`%.
//! - Deduplicates by BOTH `TxID` and `WitnessID` (a mutated witness NEVER replaces a valid tx).
//! - Checked `u128` cross-product fee-per-byte ordering + topological parent-before-child template packing.
//! - Tracks raw bytes + conservative in-memory struct/map overhead.
//! - Local policy ONLY: never blocks valid canonical consensus blocks.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use thiserror::Error;
use upow_consensus::{
    block_subsidy, build_block_template_from_view, build_multi_output_block_template_from_view,
    split_coinbase_reward_proportional, validate_normal_tx_against_view, ChainManifest,
    ChainReadView, ConsensusError, TipInfo, UtxoRecord,
};
use upow_crypto::{tx_id, witness_id};
use upow_primitives::{
    Block, ByteReader, Hash384, OutPoint, Transaction, TxBody, MAX_AUTH_GROUPS_PER_BLOCK,
    MAX_BLOCK_BYTES, MAX_COINBASE_OUTPUTS, MAX_INPUTS_PER_BLOCK, MAX_NORMAL_TX_PER_BLOCK,
    MAX_OUTPUTS_PER_BLOCK, MAX_TX_FRAME_BYTES,
};

// Count the same signature work as the structural validator. Validated V1 and
// V2 witnesses populate mutually exclusive vectors.
fn signature_cost(witness: &upow_primitives::TxWitness) -> usize {
    witness.groups.len() + witness.extended.iter().map(|g| g.signature_weight()).sum::<usize>()
}

/// Conservative per-entry struct + map indexing overhead charged to footprint budget.
const ENTRY_OVERHEAD_BYTES: usize = 512;
const PER_INPUT_OVERHEAD_BYTES: usize = 96;
const MAX_MEMPOOL_EVENTS: usize = 512;

/// Mainnet-grade mempool eviction TTL (72 hours; bounded by max_bytes/max_tx_count + fee eviction).
pub const DEFAULT_MEMPOOL_TTL_SECS: u64 = 72 * 3600;

/// Mempool v2 unconfirmed package chaining & strict fee-bump RBF limits.
pub const MAX_ANCESTOR_COUNT: usize = 25;
pub const MAX_DESCENDANT_COUNT: usize = 25;
pub const MAX_PACKAGE_BYTES: usize = 1_048_576; // 1 MiB combined raw bytes per package
pub const RBF_MIN_FEE_BUMP_PCT: u64 = 20;

fn unix_now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MempoolTxEvent {
    pub seq: u64,
    pub txid: String,
    pub event: String, // "admitted" | "rejected" | "evicted" | "requeued" | "confirmed"
    pub reason: String,
    pub tip_height: u64,
    pub unix_ms: u64,
}

#[derive(Clone, Debug)]
pub struct MempoolConfig {
    pub max_bytes: usize,
    pub max_tx_count: usize,
    pub min_fee_per_byte_num: u64,
    pub min_fee_per_byte_den: u64,
    pub ttl: Duration,
    pub max_txs_per_peer_window: usize,
    pub peer_window: Duration,
}

impl MempoolConfig {
    pub fn low_mem_1gib() -> Self {
        Self {
            max_bytes: 16 * 1024 * 1024,
            max_tx_count: 2048,
            min_fee_per_byte_num: upow_primitives::minimum_fee(1),
            min_fee_per_byte_den: if upow_primitives::PUBLIC_TESTNET { upow_primitives::FEE_QUANTUM_BYTES as u64 } else { 1 },
            ttl: Duration::from_secs(DEFAULT_MEMPOOL_TTL_SECS),
            max_txs_per_peer_window: 64,
            peer_window: Duration::from_secs(10),
        }
    }

    pub fn balanced_2gib() -> Self {
        Self {
            max_bytes: 32 * 1024 * 1024,
            max_tx_count: 4096,
            min_fee_per_byte_num: upow_primitives::minimum_fee(1),
            min_fee_per_byte_den: if upow_primitives::PUBLIC_TESTNET { upow_primitives::FEE_QUANTUM_BYTES as u64 } else { 1 },
            ttl: Duration::from_secs(DEFAULT_MEMPOOL_TTL_SECS),
            max_txs_per_peer_window: 128,
            peer_window: Duration::from_secs(10),
        }
    }

    pub fn desktop() -> Self {
        Self {
            max_bytes: 64 * 1024 * 1024,
            max_tx_count: 8192,
            min_fee_per_byte_num: upow_primitives::minimum_fee(1),
            min_fee_per_byte_den: if upow_primitives::PUBLIC_TESTNET { upow_primitives::FEE_QUANTUM_BYTES as u64 } else { 1 },
            ttl: Duration::from_secs(DEFAULT_MEMPOOL_TTL_SECS),
            max_txs_per_peer_window: 256,
            peer_window: Duration::from_secs(10),
        }
    }
}

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum MempoolError {
    #[error("transaction too large: {len} > {max}")]
    TxTooLarge { len: usize, max: usize },
    #[error("codec error: {0}")]
    Codec(String),
    #[error("coinbase transactions cannot enter mempool")]
    CoinbaseForbidden,
    #[error("duplicate transaction already in mempool")]
    AlreadyKnown,
    #[error("witness mutation rejected for known TxID")]
    WitnessMutationRejected,
    #[error("conflicting spend of outpoint already in mempool (does not satisfy strict fee-bump RBF rules)")]
    ConflictNoRbf { existing_txid: Hash384 },
    #[error("unconfirmed package limit exceeded: {0}")]
    PackageLimitExceeded(String),
    #[error("fee rate below local minimum policy")]
    FeeTooLow,
    #[error("peer submission rate limit exceeded")]
    PeerRateLimited,
    #[error("mempool full and candidate does not outbid lowest-priority entry")]
    MempoolFull,
    #[error("consensus validation failed: {0}")]
    Consensus(#[from] ConsensusError),
}

#[derive(Clone, Debug)]
struct MempoolEntry {
    tx: Transaction,
    raw_bytes: Vec<u8>,
    txid: Hash384,
    witness_id: Hash384,
    fee: u64,
    burn: u64,
    inputs: Vec<OutPoint>,
    spent: Vec<(OutPoint, UtxoRecord)>,
    created: Vec<(OutPoint, UtxoRecord)>,
    parents: Vec<Hash384>,
    input_count: usize,
    output_count: usize,
    auth_group_count: usize,
    tracked_bytes: usize,
    #[allow(dead_code)]
    admitted_at: Instant,
    /// Explicit monotonic expiry deadline (O03) — avoids `Instant::sub` underflow when restoring
    /// remaining TTL on systems whose uptime is shorter than 72 hours.
    expires_at: Instant,
    admitted_unix_ms: u64,
    admitted_tip: Hash384,
    admitted_height: u64,
}

/// Overlay exposing confirmed UTXOs minus mempool-spent inputs plus unconfirmed mempool outputs
/// at `prospective_height` (with optional `exclude_txid` for Strict Fee-Bump RBF replacement).
struct MempoolUtxoView<'a> {
    base: &'a dyn ChainReadView,
    conflicts: &'a HashMap<OutPoint, Hash384>,
    unconfirmed_utxos: &'a HashMap<OutPoint, (Hash384, UtxoRecord)>,
    exclude_txid: Option<Hash384>,
    prospective_height: u64,
}

impl<'a> ChainReadView for MempoolUtxoView<'a> {
    fn manifest(&self) -> &ChainManifest {
        self.base.manifest()
    }
    fn tip(&self) -> &TipInfo {
        self.base.tip()
    }
    fn recent_timestamps(&self) -> Result<Vec<u64>, ConsensusError> {
        self.base.recent_timestamps()
    }
    fn total_minted(&self) -> u128 {
        self.base.total_minted()
    }
    fn total_burned(&self) -> u128 {
        self.base.total_burned()
    }
    fn get_utxo(&self, op: &OutPoint) -> Result<Option<UtxoRecord>, ConsensusError> {
        if let Some(&spender) = self.conflicts.get(op) {
            if Some(spender) != self.exclude_txid {
                return Ok(None);
            }
        }
        if let Some((creator, rec)) = self.unconfirmed_utxos.get(op) {
            if Some(*creator) != self.exclude_txid {
                return Ok(Some(UtxoRecord {
                    amount: rec.amount,
                    owner: rec.owner,
                    created_height: self.prospective_height,
                    is_coinbase: false,
                }));
            }
        }
        self.base.get_utxo(op)
    }
}

impl MempoolEntry {
    /// Strict deterministic ordering via checked `u128` cross-product (zero floating point!).
    /// Higher fee-per-byte wins; tie breaks on lexicographically smaller `TxID`.
    fn outranks(&self, other: &Self) -> bool {
        let lhs = u128::from(self.fee) * u128::from(other.raw_bytes.len().max(1) as u64);
        let rhs = u128::from(other.fee) * u128::from(self.raw_bytes.len().max(1) as u64);
        lhs > rhs || (lhs == rhs && self.txid.0 < other.txid.0)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdmitReceipt {
    pub txid: String,
    pub witness_id: String,
    pub raw_bytes: usize,
    pub fee: u64,
    pub burn: u64,
    pub tip_id: String,
    pub tip_height: u64,
    pub evicted_txids: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MempoolStatus {
    pub tx_count: usize,
    pub max_tx_count: usize,
    pub tracked_bytes: usize,
    pub max_bytes: usize,
    pub tip_id: String,
    pub tip_height: u64,
    pub min_fee_per_byte_num: u64,
    pub min_fee_per_byte_den: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MempoolTxSummary {
    pub txid: String,
    pub witness_id: String,
    pub raw_bytes: usize,
    pub fee_atomic: String,
    pub burn_atomic: String,
    pub input_count: usize,
    pub output_count: usize,
    pub confirmations: u64,
    pub admitted_unix_ms: u64,
    pub admitted_height: u64,
    pub state: String,
}

/// Exact canonical framed byte length of a coinbase transaction with `payout_count` outputs:
/// `LE32(body_len) + body(2+1+32+8+48+8+8+8+4 + 56*n) + LE32(0 witness_len)` = `127 + 56 * n`.
pub const fn exact_coinbase_framed_len(payout_count: usize) -> usize {
    127usize.saturating_add(payout_count.saturating_mul(56))
}

/// Exact canonical base block size before normal transactions:
/// `HEADER_ENCODED_LEN (234) + LE32(tx_count) (4) + exact_coinbase_framed_len(payout_count)`.
pub const fn exact_block_base_bytes(payout_count: usize) -> usize {
    upow_primitives::HEADER_ENCODED_LEN
        .saturating_add(4)
        .saturating_add(exact_coinbase_framed_len(payout_count))
}

/// Diagnostic breakdown of block template packing and skipped candidate reasons.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TemplateCapacityReport {
    pub bytes_used: usize,
    pub bytes_remaining: usize,
    pub normal_txs_used: usize,
    pub normal_txs_remaining: usize,
    pub inputs_used: usize,
    pub inputs_remaining: usize,
    pub outputs_used_incl_coinbase: usize,
    pub outputs_remaining: usize,
    pub auth_groups_used: usize,
    pub auth_groups_remaining: usize,
    pub skipped_bytes: usize,
    pub skipped_tx_count: usize,
    pub skipped_inputs: usize,
    pub skipped_outputs: usize,
    pub skipped_auth_groups: usize,
    pub skipped_multi_constraint: usize,
    pub first_limiting_resource: String,
}

/// Fee suggestion tiers derived strictly from canonical serialized size and local mempool occupancy
/// (never skewed by historical outlier fees; burn is strictly excluded and displayed separately).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FeeTierEstimate {
    pub framed_bytes: usize,
    pub min_consensus_uni: u64,
    pub economy_uni: u64,
    pub normal_uni: u64,
    pub priority_uni: u64,
    pub occupancy_pct: u8,
    pub note: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReorgReconcileStats {
    pub removed_confirmed_or_invalid: usize,
    pub requeued_detached: usize,
    pub dropped_detached: usize,
}

pub struct Mempool {
    cfg: MempoolConfig,
    entries: BTreeMap<Hash384, MempoolEntry>,
    by_witness: HashMap<Hash384, Hash384>,
    conflicts: HashMap<OutPoint, Hash384>,
    unconfirmed_utxos: HashMap<OutPoint, (Hash384, UtxoRecord)>,
    children: HashMap<Hash384, Vec<Hash384>>,
    relay_budget: Option<(Instant, usize, usize)>,
    peer_rates: HashMap<[u8; 32], (Instant, usize)>,
    tracked_bytes: usize,
    last_tip_id: Hash384,
    last_tip_height: u64,
    event_seq: u64,
    events: VecDeque<MempoolTxEvent>,
}

impl Mempool {
    pub fn new(cfg: MempoolConfig, initial_tip_id: Hash384, initial_tip_height: u64) -> Self {
        Self {
            cfg,
            entries: BTreeMap::new(),
            by_witness: HashMap::new(),
            conflicts: HashMap::new(),
            unconfirmed_utxos: HashMap::new(),
            children: HashMap::new(),
            relay_budget: None,
            peer_rates: HashMap::new(),
            tracked_bytes: 0,
            last_tip_id: initial_tip_id,
            last_tip_height: initial_tip_height,
            event_seq: 0,
            events: VecDeque::new(),
        }
    }

    fn record_event(&mut self, txid: String, event: &str, reason: impl Into<String>, tip_height: u64) {
        if self.events.len() >= MAX_MEMPOOL_EVENTS {
            self.events.pop_front();
        }
        self.event_seq = self.event_seq.saturating_add(1);
        self.events.push_back(MempoolTxEvent {
            seq: self.event_seq,
            txid,
            event: event.to_string(),
            reason: reason.into(),
            tip_height,
            unix_ms: unix_now_ms(),
        });
    }

    pub fn recent_events(&self) -> Vec<MempoolTxEvent> {
        self.events.iter().cloned().collect()
    }

    pub fn events_since(&self, since_seq: u64) -> Vec<MempoolTxEvent> {
        self.events
            .iter()
            .filter(|e| e.seq > since_seq)
            .cloned()
            .collect()
    }

    pub fn latest_event_seq(&self) -> u64 {
        self.event_seq
    }

    pub fn last_event_for(&self, txid: &Hash384) -> Option<&MempoolTxEvent> {
        let hex_id = txid.to_hex();
        self.events.iter().rev().find(|e| e.txid == hex_id)
    }

    pub fn admitted_unix_ms(&self, txid: &Hash384) -> Option<u64> {
        self.entries.get(txid).map(|e| e.admitted_unix_ms)
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn tracked_bytes(&self) -> usize {
        self.tracked_bytes
    }

    pub fn contains_txid(&self, tid: &Hash384) -> bool {
        self.entries.contains_key(tid)
    }

    pub fn get_tx(&self, tid: &Hash384) -> Option<&Transaction> {
        self.entries.get(tid).map(|e| &e.tx)
    }

    pub fn status(&self) -> MempoolStatus {
        MempoolStatus {
            tx_count: self.entries.len(),
            max_tx_count: self.cfg.max_tx_count,
            tracked_bytes: self.tracked_bytes,
            max_bytes: self.cfg.max_bytes,
            tip_id: self.last_tip_id.to_hex(),
            tip_height: self.last_tip_height,
            min_fee_per_byte_num: self.cfg.min_fee_per_byte_num,
            min_fee_per_byte_den: self.cfg.min_fee_per_byte_den,
        }
    }

    pub fn list_txids_sorted(&self, limit: usize) -> Vec<Hash384> {
        let mut refs: Vec<&MempoolEntry> = self.entries.values().collect();
        refs.sort_by(|a, b| {
            if a.txid == b.txid {
                std::cmp::Ordering::Equal
            } else if a.outranks(b) {
                std::cmp::Ordering::Less
            } else {
                std::cmp::Ordering::Greater
            }
        });
        refs.into_iter().take(limit).map(|e| e.txid).collect()
    }

    pub fn evict_expired(&mut self, now: Instant) -> usize {
        let expired: Vec<Hash384> = self
            .entries
            .iter()
            .filter(|(_, e)| now >= e.expires_at)
            .map(|(k, _)| *k)
            .collect();
        let tip_h = self.last_tip_height;
        let mut removed = 0usize;
        for tid in expired {
            if self.entries.contains_key(&tid) {
                removed += self
                    .remove_entry_and_descendants(&tid, "evicted", "ttl_expired", tip_h)
                    .len();
            }
        }
        removed
    }

    fn collect_ancestors(&self, direct_parents: &[Hash384]) -> HashSet<Hash384> {
        let mut visited = HashSet::new();
        let mut queue = VecDeque::new();
        for &p in direct_parents {
            if self.entries.contains_key(&p) && visited.insert(p) {
                queue.push_back(p);
            }
        }
        while let Some(cur) = queue.pop_front() {
            if let Some(entry) = self.entries.get(&cur) {
                for &pp in &entry.parents {
                    if self.entries.contains_key(&pp) && visited.insert(pp) {
                        queue.push_back(pp);
                    }
                }
            }
        }
        visited
    }

    fn collect_descendants(&self, root: &Hash384) -> HashSet<Hash384> {
        let mut visited = HashSet::new();
        let mut queue = VecDeque::new();
        if let Some(ch) = self.children.get(root) {
            for &c in ch {
                if c != *root && self.entries.contains_key(&c) && visited.insert(c) {
                    queue.push_back(c);
                }
            }
        }
        while let Some(cur) = queue.pop_front() {
            if let Some(ch) = self.children.get(&cur) {
                for &c in ch {
                    if c != *root && self.entries.contains_key(&c) && visited.insert(c) {
                        queue.push_back(c);
                    }
                }
            }
        }
        visited
    }

    fn insert_entry_indexed(&mut self, entry: MempoolEntry) {
        let tid = entry.txid;
        let wid = entry.witness_id;
        for op in &entry.inputs {
            self.conflicts.insert(*op, tid);
        }
        for (op, rec) in &entry.created {
            self.unconfirmed_utxos.insert(*op, (tid, rec.clone()));
        }
        for &p in &entry.parents {
            let list = self.children.entry(p).or_default();
            if !list.contains(&tid) {
                list.push(tid);
            }
        }
        self.by_witness.insert(wid, tid);
        self.tracked_bytes = self.tracked_bytes.saturating_add(entry.tracked_bytes);
        self.entries.insert(tid, entry);
    }

    fn remove_entry(&mut self, tid: &Hash384) -> Option<MempoolEntry> {
        let e = self.entries.remove(tid)?;
        self.by_witness.remove(&e.witness_id);
        for op in &e.inputs {
            if self.conflicts.get(op) == Some(tid) {
                self.conflicts.remove(op);
            }
        }
        for (op, _) in &e.created {
            if self.unconfirmed_utxos.get(op).map(|(c, _)| c) == Some(tid) {
                self.unconfirmed_utxos.remove(op);
            }
        }
        for p in &e.parents {
            if let Some(list) = self.children.get_mut(p) {
                list.retain(|c| c != tid);
                if list.is_empty() {
                    self.children.remove(p);
                }
            }
        }
        self.children.remove(tid);
        self.tracked_bytes = self.tracked_bytes.saturating_sub(e.tracked_bytes);
        Some(e)
    }

    fn remove_entry_and_descendants(
        &mut self,
        tid: &Hash384,
        event: &str,
        reason: &str,
        tip_h: u64,
    ) -> Vec<Hash384> {
        let mut to_remove: Vec<Hash384> = self.collect_descendants(tid).into_iter().collect();
        to_remove.sort_by(|a, b| a.0.cmp(&b.0));
        to_remove.push(*tid);
        let mut removed = Vec::new();
        for id in to_remove {
            if self.remove_entry(&id).is_some() {
                self.record_event(id.to_hex(), event, reason, tip_h);
                removed.push(id);
            }
        }
        removed
    }

    /// Returns all mempool txids ordered strictly parents-before-children with `outranks` tie-break.
    fn topological_order_ids(&self) -> Vec<Hash384> {
        let mut remaining_parents: HashMap<Hash384, usize> =
            HashMap::with_capacity(self.entries.len());
        let mut ready: Vec<Hash384> = Vec::new();
        for (&tid, e) in &self.entries {
            let cnt = e.parents.iter().filter(|p| self.entries.contains_key(p)).count();
            if cnt == 0 {
                ready.push(tid);
            } else {
                remaining_parents.insert(tid, cnt);
            }
        }
        let mut out = Vec::with_capacity(self.entries.len());
        while !ready.is_empty() {
            let mut best_idx = 0usize;
            for i in 1..ready.len() {
                let a = &self.entries[&ready[i]];
                let b = &self.entries[&ready[best_idx]];
                if a.outranks(b) {
                    best_idx = i;
                }
            }
            let tid = ready.swap_remove(best_idx);
            out.push(tid);
            if let Some(ch) = self.children.get(&tid) {
                for &c in ch {
                    if let Some(cnt) = remaining_parents.get_mut(&c) {
                        *cnt = cnt.saturating_sub(1);
                        if *cnt == 0 {
                            remaining_parents.remove(&c);
                            ready.push(c);
                        }
                    }
                }
            }
        }
        out
    }

    /// Returns whether `op` is currently spent by an admitted mempool transaction.
    pub fn is_outpoint_spent(&self, op: &OutPoint) -> bool {
        self.conflicts.contains_key(op)
    }

    /// Computes an owner's mempool spend/change delta at `prospective_height`:
    /// - `spent`: outpoints currently consumed by mempool transactions belonging to `owner`.
    /// - `unconfirmed`: unspent outputs created in the mempool for `owner` (stamped with `prospective_height`).
    pub fn owner_mempool_delta(
        &self,
        owner: &Hash384,
        prospective_height: u64,
    ) -> (HashSet<OutPoint>, Vec<(OutPoint, UtxoRecord)>) {
        let mut spent = HashSet::new();
        for e in self.entries.values() {
            for (op, rec) in &e.spent {
                if rec.owner == *owner {
                    spent.insert(*op);
                }
            }
        }
        let mut unconfirmed: Vec<(OutPoint, UtxoRecord)> = self
            .unconfirmed_utxos
            .iter()
            .filter(|(op, (_, rec))| rec.owner == *owner && !self.conflicts.contains_key(op))
            .map(|(op, (_, rec))| {
                (
                    *op,
                    UtxoRecord {
                        amount: rec.amount,
                        owner: rec.owner,
                        created_height: prospective_height,
                        is_coinbase: false,
                    },
                )
            })
            .collect();
        unconfirmed.sort_by(|a, b| {
            a.0.txid
                .0
                .cmp(&b.0.txid.0)
                .then_with(|| a.0.output_index.cmp(&b.0.output_index))
        });
        (spent, unconfirmed)
    }

    fn check_peer_rate(&mut self, peer: [u8; 32], now: Instant) -> Result<(), MempoolError> {
        if self.peer_rates.len() >= 256 && !self.peer_rates.contains_key(&peer) {
            self.peer_rates
                .retain(|_, (ts, _)| now.saturating_duration_since(*ts) < self.cfg.peer_window);
        }
        if self.peer_rates.len() >= 256 && !self.peer_rates.contains_key(&peer) {
            return Err(MempoolError::PeerRateLimited);
        }
        let slot = self.peer_rates.entry(peer).or_insert((now, 0));
        if now.saturating_duration_since(slot.0) >= self.cfg.peer_window {
            *slot = (now, 0);
        }
        if slot.1 >= self.cfg.max_txs_per_peer_window {
            return Err(MempoolError::PeerRateLimited);
        }
        slot.1 += 1;
        Ok(())
    }

    /// Validates and admits raw canonical transaction bytes against a consistent `ChainReadView`.
    pub fn admit_raw_tx(
        &mut self,
        view: &dyn ChainReadView,
        raw: &[u8],
        source_peer: Option<[u8; 32]>,
        now: Instant,
    ) -> Result<AdmitReceipt, MempoolError> {
        if raw.len() > MAX_TX_FRAME_BYTES {
            return Err(MempoolError::TxTooLarge {
                len: raw.len(),
                max: MAX_TX_FRAME_BYTES,
            });
        }
        if let Some(p) = source_peer {
            self.check_peer_rate(p, now)?;
            if upow_primitives::PUBLIC_TESTNET {
                // A shared budget bounds work even when peer identities rotate.
                let slot = self.relay_budget.get_or_insert((now,0,0));
                if now.saturating_duration_since(slot.0) >= Duration::from_secs(10) {
                    *slot = (now,0,0);
                }
                if slot.1 + raw.len().max(upow_primitives::FEE_QUANTUM_BYTES) > 8 * 1024 * 1024 {
                    return Err(MempoolError::PeerRateLimited);
                }
                slot.1 += raw.len().max(upow_primitives::FEE_QUANTUM_BYTES);
            }
        }

        let mut reader = ByteReader::new(raw);
        let tx = Transaction::decode_from_reader(&mut reader)
            .map_err(|e| MempoolError::Codec(e.to_string()))?;
        if reader.remaining() != 0 {
            return Err(MempoolError::Codec(format!(
                "trailing bytes: {}",
                reader.remaining()
            )));
        }
        let TxBody::Normal(ref nb) = tx.body else {
            return Err(MempoolError::CoinbaseForbidden);
        };

        if nb.fee < upow_primitives::minimum_fee(raw.len()) {
            return Err(MempoolError::FeeTooLow);
        }
        if source_peer.is_some() && upow_primitives::PUBLIC_TESTNET {
            let cost = signature_cost(&tx.witness).max(1);
            if let Some(slot) = self.relay_budget.as_mut() {
                if slot.2 + cost > MAX_AUTH_GROUPS_PER_BLOCK { return Err(MempoolError::PeerRateLimited); }
                slot.2 += cost;
            }
        }
        self.evict_expired(now);
        let body_bytes = tx
            .body
            .encode()
            .map_err(|e| MempoolError::Codec(e.to_string()))?;
        let wit_bytes = tx
            .witness
            .encode_for_body(&tx.body)
            .map_err(|e| MempoolError::Codec(e.to_string()))?;
        let tid = tx_id(&body_bytes);
        let wid = witness_id(&body_bytes, &wit_bytes);

        if let Some(existing) = self.entries.get(&tid) {
            if existing.witness_id == wid {
                self.record_event(tid.to_hex(), "rejected", "already_known", view.tip().height);
                return Err(MempoolError::AlreadyKnown);
            }
            self.record_event(
                tid.to_hex(),
                "rejected",
                "witness_mutation_rejected",
                view.tip().height,
            );
            return Err(MempoolError::WitnessMutationRejected);
        }
        if self.by_witness.contains_key(&wid) {
            self.record_event(tid.to_hex(), "rejected", "already_known", view.tip().height);
            return Err(MempoolError::AlreadyKnown);
        }

        // Local fee-per-byte floor check BEFORE expensive ML-DSA-44 verification!
        if self.cfg.min_fee_per_byte_num > 0 {
            let lhs = u128::from(nb.fee) * u128::from(self.cfg.min_fee_per_byte_den.max(1));
            let rhs = u128::from(raw.len() as u64) * u128::from(self.cfg.min_fee_per_byte_num);
            if lhs < rhs {
                self.record_event(tid.to_hex(), "rejected", "fee_too_low", view.tip().height);
                return Err(MempoolError::FeeTooLow);
            }
        }

        // Detect conflicting spends and check Strict Fee-Bump Only RBF BEFORE expensive ML-DSA-44 verification!
        let mut conflicting_txids: Vec<Hash384> = Vec::new();
        for inp in &nb.inputs {
            if let Some(&existing_txid) = self.conflicts.get(&inp.outpoint) {
                if !conflicting_txids.contains(&existing_txid) {
                    conflicting_txids.push(existing_txid);
                }
            }
        }
        let mut replace_target: Option<Hash384> = None;
        if !conflicting_txids.is_empty() {
            let primary = conflicting_txids[0];
            let reject_conflict = |mp: &mut Mempool, tid: Hash384, reason: &str, h: u64| {
                mp.record_event(
                    tid.to_hex(),
                    "rejected",
                    format!("conflict_no_rbf:{reason}:{}", &primary.to_hex()[..16]),
                    h,
                );
                Err(MempoolError::ConflictNoRbf {
                    existing_txid: primary,
                })
            };
            if conflicting_txids.len() != 1 {
                return reject_conflict(self, tid, "multi_conflict", view.tip().height);
            }
            let Some(existing) = self.entries.get(&primary) else {
                return reject_conflict(self, tid, "missing_existing", view.tip().height);
            };
            if self.children.get(&primary).is_some_and(|c| !c.is_empty()) {
                return reject_conflict(self, tid, "has_children", view.tip().height);
            }
            let new_input_set: HashSet<OutPoint> = nb.inputs.iter().map(|i| i.outpoint).collect();
            if !existing.inputs.iter().all(|op| new_input_set.contains(op)) {
                return reject_conflict(self, tid, "inputs_dropped", view.tip().height);
            }
            if nb.burn != existing.burn {
                return reject_conflict(self, tid, "burn_changed", view.tip().height);
            }
            // Strict recipient preservation: non-sender recipient outputs may never decrease.
            let sender_owners: HashSet<Hash384> =
                existing.spent.iter().map(|(_, rec)| rec.owner).collect();
            let mut old_recip: HashMap<Hash384, u128> = HashMap::new();
            let mut new_recip: HashMap<Hash384, u128> = HashMap::new();
            if let TxBody::Normal(ref old_nb) = existing.tx.body {
                for out in &old_nb.outputs {
                    if !sender_owners.contains(&out.owner) {
                        *old_recip.entry(out.owner).or_insert(0) += u128::from(out.amount);
                    }
                }
            }
            for out in &nb.outputs {
                if !sender_owners.contains(&out.owner) {
                    *new_recip.entry(out.owner).or_insert(0) += u128::from(out.amount);
                }
            }
            if old_recip
                .iter()
                .any(|(owner, &amt)| new_recip.get(owner).copied().unwrap_or(0) < amt)
            {
                return reject_conflict(self, tid, "recipient_reduced", view.tip().height);
            }
            // Anti-spam fee bump: >= RBF_MIN_FEE_BUMP_PCT% (20%) absolute bump AND strictly higher fee rate.
            let min_bump = (existing.fee / (100 / RBF_MIN_FEE_BUMP_PCT))
                .max(upow_primitives::minimum_fee(raw.len()))
                .max(1);
            let min_required_fee = existing.fee.saturating_add(min_bump);
            let new_rate_lhs =
                u128::from(nb.fee) * u128::from(existing.raw_bytes.len().max(1) as u64);
            let old_rate_rhs =
                u128::from(existing.fee) * u128::from(raw.len().max(1) as u64);
            if nb.fee < min_required_fee || new_rate_lhs <= old_rate_rhs {
                return reject_conflict(self, tid, "insufficient_bump", view.tip().height);
            }
            replace_target = Some(primary);
        }

        // Identify direct in-mempool parents (unconfirmed outputs spent by this transaction).
        let mut parents: Vec<Hash384> = Vec::new();
        for inp in &nb.inputs {
            if let Some(&(parent_tid, _)) = self.unconfirmed_utxos.get(&inp.outpoint) {
                if Some(parent_tid) != replace_target && !parents.contains(&parent_tid) {
                    parents.push(parent_tid);
                }
            }
        }

        // Enforce bounded unconfirmed ancestor & descendant package limits BEFORE ML-DSA-44 verification!
        let ancestors = self.collect_ancestors(&parents);
        if ancestors.len().saturating_add(1) > MAX_ANCESTOR_COUNT {
            let reason = format!(
                "ancestor count {} exceeds {}",
                ancestors.len().saturating_add(1),
                MAX_ANCESTOR_COUNT
            );
            self.record_event(tid.to_hex(), "rejected", format!("package_limit:{reason}"), view.tip().height);
            return Err(MempoolError::PackageLimitExceeded(reason));
        }
        let anc_bytes: usize = ancestors
            .iter()
            .filter_map(|id| self.entries.get(id).map(|e| e.raw_bytes.len()))
            .sum();
        if anc_bytes.saturating_add(raw.len()) > MAX_PACKAGE_BYTES {
            let reason = format!(
                "ancestor package bytes {} exceeds {}",
                anc_bytes.saturating_add(raw.len()),
                MAX_PACKAGE_BYTES
            );
            self.record_event(tid.to_hex(), "rejected", format!("package_limit:{reason}"), view.tip().height);
            return Err(MempoolError::PackageLimitExceeded(reason));
        }
        for anc_id in &ancestors {
            let mut desc = self.collect_descendants(anc_id);
            if let Some(rt) = replace_target {
                desc.remove(&rt);
            }
            // Inclusive descendant package = {anc_id} U desc U {candidate}.
            let desc_count = desc.len().saturating_add(2);
            if desc_count > MAX_DESCENDANT_COUNT {
                let reason = format!(
                    "descendant count {desc_count} exceeds {MAX_DESCENDANT_COUNT}"
                );
                self.record_event(tid.to_hex(), "rejected", format!("package_limit:{reason}"), view.tip().height);
                return Err(MempoolError::PackageLimitExceeded(reason));
            }
            let desc_bytes: usize = self
                .entries
                .get(anc_id)
                .map_or(0, |e| e.raw_bytes.len())
                .saturating_add(
                    desc.iter()
                        .filter_map(|id| self.entries.get(id).map(|e| e.raw_bytes.len()))
                        .sum(),
                )
                .saturating_add(raw.len());
            if desc_bytes > MAX_PACKAGE_BYTES {
                let reason = format!(
                    "descendant package bytes {desc_bytes} exceeds {MAX_PACKAGE_BYTES}"
                );
                self.record_event(tid.to_hex(), "rejected", format!("package_limit:{reason}"), view.tip().height);
                return Err(MempoolError::PackageLimitExceeded(reason));
            }
        }

        // Shared single-source consensus validation over MempoolUtxoView at prospective tip.height + 1.
        let spend_height = view
            .tip()
            .height
            .checked_add(1)
            .ok_or(ConsensusError::AmountOverflow)?;
        let validated = {
            let mp_view = MempoolUtxoView {
                base: view,
                conflicts: &self.conflicts,
                unconfirmed_utxos: &self.unconfirmed_utxos,
                exclude_txid: replace_target,
                prospective_height: spend_height,
            };
            match validate_normal_tx_against_view(&mp_view, &tx, spend_height) {
                Ok(v) => v,
                Err(e) => {
                    self.record_event(
                        tid.to_hex(),
                        "rejected",
                        format!("consensus:{e}"),
                        view.tip().height,
                    );
                    return Err(MempoolError::Consensus(e));
                }
            }
        };

        let inputs: Vec<OutPoint> = nb.inputs.iter().map(|i| i.outpoint).collect();
        let input_count = nb.inputs.len();
        let output_count = nb.outputs.len();
        let tracked = raw
            .len()
            .saturating_add(ENTRY_OVERHEAD_BYTES)
            .saturating_add(input_count.saturating_mul(PER_INPUT_OVERHEAD_BYTES));
        let auth_group_count = signature_cost(&tx.witness);
        let admitted_unix_ms = unix_now_ms();
        let candidate = MempoolEntry {
            tx,
            raw_bytes: raw.to_vec(),
            txid: tid,
            witness_id: wid,
            fee: validated.fee,
            burn: validated.burn,
            inputs,
            spent: validated.spent,
            created: validated.created,
            parents,
            input_count,
            output_count,
            auth_group_count,
            tracked_bytes: tracked,
            admitted_at: now,
            expires_at: now + self.cfg.ttl,
            admitted_unix_ms,
            admitted_tip: view.tip().block_id,
            admitted_height: view.tip().height,
        };

        // Decide all victims before mutating the pool. Never evict ancestors or replace_target;
        // account for bytes/count freed by replace_target and by any evicted victim's descendants.
        let replaced_tracked = replace_target
            .and_then(|rt| self.entries.get(&rt).map(|e| e.tracked_bytes))
            .unwrap_or(0);
        let replaced_count = usize::from(replace_target.is_some());
        let mut protected = ancestors;
        if let Some(rt) = replace_target {
            protected.insert(rt);
        }
        let mut victims: Vec<Hash384> = Vec::new();
        let mut planned_removed: HashSet<Hash384> = HashSet::new();
        let mut bytes = self
            .tracked_bytes
            .saturating_sub(replaced_tracked)
            .saturating_add(candidate.tracked_bytes);
        let mut count = self.entries.len().saturating_sub(replaced_count) + 1;
        if count > self.cfg.max_tx_count || bytes > self.cfg.max_bytes {
            let mut ranked: Vec<_> = self.entries.values().collect();
            ranked.sort_unstable_by(|a, b| {
                if a.txid == b.txid {
                    std::cmp::Ordering::Equal
                } else if a.outranks(b) {
                    std::cmp::Ordering::Greater
                } else {
                    std::cmp::Ordering::Less
                }
            });
            for entry in ranked {
                if protected.contains(&entry.txid) || planned_removed.contains(&entry.txid) {
                    continue;
                }
                if !candidate.outranks(entry) {
                    break;
                }
                let mut group = self.collect_descendants(&entry.txid);
                group.insert(entry.txid);
                victims.push(entry.txid);
                for id in group {
                    if planned_removed.insert(id) {
                        if let Some(re) = self.entries.get(&id) {
                            count = count.saturating_sub(1);
                            bytes = bytes.saturating_sub(re.tracked_bytes);
                        }
                    }
                }
                if count <= self.cfg.max_tx_count && bytes <= self.cfg.max_bytes {
                    break;
                }
            }
            if count > self.cfg.max_tx_count || bytes > self.cfg.max_bytes {
                self.record_event(tid.to_hex(), "rejected", "mempool_full", view.tip().height);
                return Err(MempoolError::MempoolFull);
            }
        }
        let mut evicted_txids = Vec::new();
        if let Some(old_tid) = replace_target {
            if self.remove_entry(&old_tid).is_some() {
                let id = old_tid.to_hex();
                self.record_event(id.clone(), "replaced", "rbf_fee_bump", view.tip().height);
                evicted_txids.push(id);
            }
        }
        for victim in victims {
            for removed_id in self.remove_entry_and_descendants(
                &victim,
                "evicted",
                "fee_eviction",
                view.tip().height,
            ) {
                evicted_txids.push(removed_id.to_hex());
            }
        }

        let receipt = AdmitReceipt {
            txid: tid.to_hex(),
            witness_id: wid.to_hex(),
            raw_bytes: raw.len(),
            fee: candidate.fee,
            burn: candidate.burn,
            tip_id: view.tip().block_id.to_hex(),
            tip_height: view.tip().height,
            evicted_txids,
        };
        self.insert_entry_indexed(candidate);
        self.last_tip_id = view.tip().block_id;
        self.last_tip_height = view.tip().height;
        self.record_event(tid.to_hex(), "admitted", "ok", view.tip().height);
        Ok(receipt)
    }

    /// Reconciles mempool after a newly committed active tip or reorg.
    /// - Drains and revalidates entries strictly in topological parent-before-child order against
    ///   the new confirmed `ChainReadView` + already-kept mempool overlay (handles confirmations,
    ///   conflicts, maturity changes, AND `created_height` signature shifts on unmined parents!).
    /// - Optionally attempts to requeue `detached_txs` (normal txs only; coinbase skipped).
    pub fn on_new_tip_committed(
        &mut self,
        view: &dyn ChainReadView,
        detached_txs: &[Transaction],
        now: Instant,
    ) -> ReorgReconcileStats {
        let mut stats = ReorgReconcileStats::default();
        self.evict_expired(now);
        let spend_height = match view.tip().height.checked_add(1) {
            Some(h) => h,
            None => return stats,
        };

        let tip_h = view.tip().height;
        let topo_ids = self.topological_order_ids();
        let mut drained = std::mem::take(&mut self.entries);
        self.by_witness.clear();
        self.conflicts.clear();
        self.unconfirmed_utxos.clear();
        self.children.clear();
        self.tracked_bytes = 0;

        let mut failed_parents: HashSet<Hash384> = HashSet::new();
        for tid in topo_ids {
            let Some(mut entry) = drained.remove(&tid) else {
                continue;
            };
            let had_unconfirmed_parents = !entry.parents.is_empty();
            let parent_failed = entry.parents.iter().any(|p| failed_parents.contains(p));
            let res = {
                let mp_view = MempoolUtxoView {
                    base: view,
                    conflicts: &self.conflicts,
                    unconfirmed_utxos: &self.unconfirmed_utxos,
                    exclude_txid: None,
                    prospective_height: spend_height,
                };
                validate_normal_tx_against_view(&mp_view, &entry.tx, spend_height)
            };
            match res {
                Ok(validated) => {
                    let mut new_parents = Vec::new();
                    for (op, _) in &validated.spent {
                        if let Some(&(parent_tid, _)) = self.unconfirmed_utxos.get(op) {
                            if !new_parents.contains(&parent_tid) {
                                new_parents.push(parent_tid);
                            }
                        }
                    }
                    entry.parents = new_parents;
                    entry.spent = validated.spent;
                    entry.created = validated.created;
                    entry.admitted_tip = view.tip().block_id;
                    entry.admitted_height = tip_h;
                    self.insert_entry_indexed(entry);
                }
                Err(err) => {
                    match err {
                        ConsensusError::MissingInput if !parent_failed => {
                            self.record_event(tid.to_hex(), "confirmed", "confirmed_or_spent", tip_h);
                        }
                        ConsensusError::MissingInput => {
                            failed_parents.insert(tid);
                            self.record_event(tid.to_hex(), "evicted", "parent_invalidated", tip_h);
                        }
                        ConsensusError::InvalidSignature if had_unconfirmed_parents => {
                            failed_parents.insert(tid);
                            self.record_event(
                                tid.to_hex(),
                                "evicted",
                                "unconfirmed_parent_height_shifted",
                                tip_h,
                            );
                        }
                        other => {
                            failed_parents.insert(tid);
                            self.record_event(
                                tid.to_hex(),
                                "evicted",
                                format!("reorg_invalid:{other}"),
                                tip_h,
                            );
                        }
                    }
                    stats.removed_confirmed_or_invalid += 1;
                }
            }
        }

        self.requeue_detached(view, detached_txs, now, &mut stats);
        self.last_tip_id = view.tip().block_id;
        self.last_tip_height = view.tip().height;
        stats
    }

    /// Re-admits detached ordinary transactions after a shallow reorg commit, returning
    /// the exact `Hash384` TxIDs newly re-admitted so the node can re-announce them (K04).
    pub fn requeue_detached(
        &mut self,
        view: &dyn ChainReadView,
        detached_txs: &[Transaction],
        now: Instant,
        stats: &mut ReorgReconcileStats,
    ) -> Vec<(Hash384, Hash384)> {
        let tip_h = view.tip().height;
        let mut requeued_ids = Vec::new();
        for tx in detached_txs {
            if !matches!(tx.body, TxBody::Normal(_)) {
                continue;
            }
            if let Ok(raw) = tx.encode_framed() {
                match self.admit_raw_tx(view, &raw, None, now) {
                    Ok(receipt) => {
                        if let (Ok(tid), Ok(wid)) = (
                            Hash384::from_hex(&receipt.txid),
                            Hash384::from_hex(&receipt.witness_id),
                        ) {
                            requeued_ids.push((tid, wid));
                        }
                        self.record_event(receipt.txid, "requeued", "reorg_detached", tip_h);
                        stats.requeued_detached += 1;
                    }
                    Err(_) => stats.dropped_detached += 1,
                }
            }
        }
        requeued_ids
    }

    /// Atomically persists bounded raw mempool transactions WITH admission age & remaining TTL (O03).
    /// Format `UPOWMP02`: `[magic(8)][saved_unix_ms: u64 LE][count: u32 LE]` followed by
    /// `[admitted_unix_ms: u64 LE][remaining_ttl_ms: u64 LE][len: u32 LE][framed_tx]`.
    pub fn save_snapshot(&self, path: &std::path::Path) -> std::io::Result<usize> {
        let now_unix_ms = unix_now_ms();
        self.save_snapshot_at(path, Instant::now(), now_unix_ms)
    }

    pub fn save_snapshot_at(
        &self,
        path: &std::path::Path,
        now: Instant,
        now_unix_ms: u64,
    ) -> std::io::Result<usize> {
        use std::io::Write;
        const MAGIC: &[u8; 8] = b"UPOWMP02";
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| std::path::Path::new("."));
        std::fs::create_dir_all(parent)?;
        let mut buf: Vec<u8> = Vec::with_capacity(20 + self.tracked_bytes.min(8 * 1024 * 1024));
        buf.extend_from_slice(MAGIC);
        buf.extend_from_slice(&now_unix_ms.to_le_bytes());
        let mut count: u32 = 0;
        buf.extend_from_slice(&0u32.to_le_bytes());
        for tid in self.topological_order_ids() {
            let Some(entry) = self.entries.get(&tid) else {
                continue;
            };
            let rem_ms = entry
                .expires_at
                .saturating_duration_since(now)
                .as_millis()
                .min(u128::from(u64::MAX)) as u64;
            if rem_ms == 0 {
                continue;
            }
            let raw = match entry.tx.encode_framed() {
                Ok(r) => r,
                Err(_) => continue,
            };
            if buf.len().saturating_add(20 + raw.len()) > self.cfg.max_bytes {
                break;
            }
            let len = match u32::try_from(raw.len()) {
                Ok(l) => l,
                Err(_) => continue,
            };
            buf.extend_from_slice(&entry.admitted_unix_ms.to_le_bytes());
            buf.extend_from_slice(&rem_ms.to_le_bytes());
            buf.extend_from_slice(&len.to_le_bytes());
            buf.extend_from_slice(&raw);
            count += 1;
        }
        buf[16..20].copy_from_slice(&count.to_le_bytes());
        let tmp_path = path.with_extension("bin.tmp");
        {
            let mut f = std::fs::File::create(&tmp_path)?;
            f.write_all(&buf)?;
            f.sync_all()?;
        }
        std::fs::rename(&tmp_path, path)?;
        Ok(count as usize)
    }

    /// Reloads a bounded mempool snapshot (`UPOWMP02` or legacy `UPOWMP01`), preserving exact
    /// remaining TTL across restarts and revalidating every transaction against `view` (O03).
    pub fn load_and_revalidate(
        &mut self,
        path: &std::path::Path,
        view: &dyn ChainReadView,
        now: Instant,
    ) -> (usize, usize) {
        let now_unix_ms = unix_now_ms();
        self.load_and_revalidate_at(path, view, now, now_unix_ms)
    }

    pub fn load_and_revalidate_at(
        &mut self,
        path: &std::path::Path,
        view: &dyn ChainReadView,
        now: Instant,
        now_unix_ms: u64,
    ) -> (usize, usize) {
        const MAGIC_V2: &[u8; 8] = b"UPOWMP02";
        const MAGIC_V1: &[u8; 8] = b"UPOWMP01";
        let Ok(bytes) = std::fs::read(path) else {
            return (0, 0);
        };
        if bytes.len() < 12 || bytes.len() > self.cfg.max_bytes + 20 {
            return (0, 0);
        }
        let max_ttl_ms = self.cfg.ttl.as_millis().min(u128::from(u64::MAX)) as u64;
        let mut admitted = 0usize;
        let mut rejected = 0usize;

        if &bytes[..8] == MAGIC_V2 {
            if bytes.len() < 20 {
                return (0, 0);
            }
            let saved_unix_ms = u64::from_le_bytes(bytes[8..16].try_into().unwrap());
            let count = u32::from_le_bytes(bytes[16..20].try_into().unwrap()) as usize;
            // Clamp backward clock jumps safely (saturating_sub -> 0 elapsed, capped at max_ttl_ms).
            let elapsed_ms = now_unix_ms.saturating_sub(saved_unix_ms);
            let mut pos = 20usize;
            for _ in 0..count.min(self.cfg.max_tx_count) {
                if pos + 20 > bytes.len() {
                    break;
                }
                let orig_admitted_ms = u64::from_le_bytes(bytes[pos..pos + 8].try_into().unwrap());
                let saved_rem_ms = u64::from_le_bytes(bytes[pos + 8..pos + 16].try_into().unwrap());
                let len = u32::from_le_bytes(bytes[pos + 16..pos + 20].try_into().unwrap()) as usize;
                pos += 20;
                if pos.saturating_add(len) > bytes.len() {
                    break;
                }
                // Future-dated admission timestamps are clamped to `now_unix_ms`.
                let clamped_admitted = orig_admitted_ms.min(now_unix_ms);
                let remaining_ms = saved_rem_ms.min(max_ttl_ms).saturating_sub(elapsed_ms);
                if remaining_ms == 0 {
                    rejected += 1;
                    pos += len;
                    continue;
                }
                match self.admit_raw_tx(view, &bytes[pos..pos + len], None, now) {
                    Ok(receipt) => {
                        if let Ok(tid) = Hash384::from_hex(&receipt.txid) {
                            if let Some(entry) = self.entries.get_mut(&tid) {
                                entry.admitted_unix_ms = clamped_admitted;
                                entry.expires_at = now + Duration::from_millis(remaining_ms);
                            }
                        }
                        admitted += 1;
                    }
                    Err(_) => rejected += 1,
                }
                pos += len;
            }
            return (admitted, rejected);
        }

        // Legacy UPOWMP01 fallback: no persisted age; revalidate with bounded policy TTL.
        if &bytes[..8] != MAGIC_V1 {
            return (0, 0);
        }
        let count = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]) as usize;
        let mut pos = 12usize;
        for _ in 0..count.min(self.cfg.max_tx_count) {
            if pos + 4 > bytes.len() {
                break;
            }
            let len = u32::from_le_bytes([
                bytes[pos],
                bytes[pos + 1],
                bytes[pos + 2],
                bytes[pos + 3],
            ]) as usize;
            pos += 4;
            if pos.saturating_add(len) > bytes.len() {
                break;
            }
            match self.admit_raw_tx(view, &bytes[pos..pos + len], None, now) {
                Ok(_) => admitted += 1,
                Err(_) => rejected += 1,
            }
            pos += len;
        }
        (admitted, rejected)
    }

    /// Builds a valid local mining block template respecting all consensus block caps.
    /// Uses exact canonical byte accounting (no hardcoded 1024 reserve, no +4 double count).
    pub fn build_mining_template(
        &self,
        view: &dyn ChainReadView,
        recent_timestamps: &[u64],
        miner_owner: Hash384,
        extra_nonce: u64,
        timestamp: u64,
    ) -> Block {
        self.build_mining_template_with_report(
            view,
            recent_timestamps,
            miner_owner,
            extra_nonce,
            timestamp,
        )
        .0
    }

    /// Selects mempool entries using **CPFP ancestor-package fee-rate scoring** (Bitcoin Core style):
    /// each candidate is scored by `(unconfirmed ancestor fees + own fee) / (unconfirmed ancestor bytes + own bytes)`
    /// using checked `u128` cross-products. Winning packages are emitted strictly parents-before-children.
    /// Skipped packages never unlock their children, preventing orphan transactions inside blocks.
    fn select_topological_entries(
        &self,
        base_bytes: usize,
        base_outputs: usize,
    ) -> (Vec<Transaction>, TemplateCapacityReport, u64) {
        let mut included: HashSet<Hash384> = HashSet::with_capacity(self.entries.len());
        let mut skipped: HashSet<Hash384> = HashSet::new();
        let mut selected = Vec::new();
        let mut bytes_used = base_bytes;
        let mut inputs_used = 0usize;
        let mut outputs_used = base_outputs;
        let mut groups_used = 0usize;
        let mut selected_fees = 0u64;
        let mut report = TemplateCapacityReport::default();

        loop {
            let mut best: Option<(Hash384, u128, u128, Vec<Hash384>)> = None;
            for &tid in self.entries.keys() {
                if included.contains(&tid) || skipped.contains(&tid) {
                    continue;
                }
                // Gather unincluded ancestors of `tid` plus `tid` itself.
                let mut pkg_set: HashSet<Hash384> = HashSet::new();
                let mut stack = vec![tid];
                let mut blocked_by_skipped = false;
                while let Some(cur) = stack.pop() {
                    if included.contains(&cur) || !pkg_set.insert(cur) {
                        continue;
                    }
                    if skipped.contains(&cur) {
                        blocked_by_skipped = true;
                        break;
                    }
                    if let Some(e) = self.entries.get(&cur) {
                        for &p in &e.parents {
                            if self.entries.contains_key(&p) && !included.contains(&p) {
                                stack.push(p);
                            }
                        }
                    }
                }
                if blocked_by_skipped {
                    skipped.insert(tid);
                    continue;
                }
                let mut pkg_fee = 0u128;
                let mut pkg_bytes = 0u128;
                for id in &pkg_set {
                    if let Some(e) = self.entries.get(id) {
                        pkg_fee = pkg_fee.saturating_add(u128::from(e.fee));
                        pkg_bytes = pkg_bytes.saturating_add(u128::from(e.raw_bytes.len().max(1) as u64));
                    }
                }
                let pkg_bytes = pkg_bytes.max(1);
                let better = match &best {
                    None => true,
                    Some((best_tid, best_fee, best_bytes, _)) => {
                        let lhs = pkg_fee.saturating_mul(*best_bytes);
                        let rhs = (*best_fee).saturating_mul(pkg_bytes);
                        lhs > rhs || (lhs == rhs && tid.0 < best_tid.0)
                    }
                };
                if better {
                    let pkg_vec: Vec<Hash384> = pkg_set.into_iter().collect();
                    best = Some((tid, pkg_fee, pkg_bytes, pkg_vec));
                }
            }

            let Some((best_tid, _pkg_fee, _pkg_bytes, pkg_vec)) = best else {
                break;
            };

            let mut pkg_raw_bytes = 0usize;
            let mut pkg_in = 0usize;
            let mut pkg_out = 0usize;
            let mut pkg_grp = 0usize;
            let mut pkg_fee_u64 = 0u64;
            for id in &pkg_vec {
                let e = &self.entries[id];
                pkg_raw_bytes = pkg_raw_bytes.saturating_add(e.raw_bytes.len());
                pkg_in = pkg_in.saturating_add(e.input_count);
                pkg_out = pkg_out.saturating_add(e.output_count);
                pkg_grp = pkg_grp.saturating_add(e.auth_group_count);
                pkg_fee_u64 = pkg_fee_u64.saturating_add(e.fee);
            }

            let cap_tx = selected.len().saturating_add(pkg_vec.len()) > MAX_NORMAL_TX_PER_BLOCK;
            let cap_bytes = bytes_used.saturating_add(pkg_raw_bytes) > MAX_BLOCK_BYTES;
            let cap_in = inputs_used.saturating_add(pkg_in) > MAX_INPUTS_PER_BLOCK;
            let cap_out = outputs_used.saturating_add(pkg_out) > MAX_OUTPUTS_PER_BLOCK;
            let cap_grp = groups_used.saturating_add(pkg_grp) > MAX_AUTH_GROUPS_PER_BLOCK;
            let hit_count = usize::from(cap_tx)
                + usize::from(cap_bytes)
                + usize::from(cap_in)
                + usize::from(cap_out)
                + usize::from(cap_grp);
            if hit_count > 0 {
                if cap_tx {
                    report.skipped_tx_count += 1;
                }
                if cap_bytes {
                    report.skipped_bytes += 1;
                }
                if cap_in {
                    report.skipped_inputs += 1;
                }
                if cap_out {
                    report.skipped_outputs += 1;
                }
                if cap_grp {
                    report.skipped_auth_groups += 1;
                }
                if hit_count > 1 {
                    report.skipped_multi_constraint += 1;
                }
                if report.first_limiting_resource.is_empty() {
                    report.first_limiting_resource = if cap_bytes {
                        "bytes"
                    } else if cap_tx {
                        "normal_txs"
                    } else if cap_in {
                        "inputs"
                    } else if cap_out {
                        "outputs"
                    } else {
                        "auth_groups"
                    }
                    .to_string();
                }
                skipped.insert(best_tid);
                continue;
            }

            // Order `pkg_vec` strictly parent-before-child via Kahn's algorithm.
            let pkg_set: HashSet<Hash384> = pkg_vec.iter().copied().collect();
            let mut rem: HashMap<Hash384, usize> = HashMap::with_capacity(pkg_vec.len());
            let mut ready: Vec<Hash384> = Vec::new();
            for &id in &pkg_vec {
                let cnt = self.entries[&id]
                    .parents
                    .iter()
                    .filter(|p| pkg_set.contains(p))
                    .count();
                if cnt == 0 {
                    ready.push(id);
                } else {
                    rem.insert(id, cnt);
                }
            }
            while !ready.is_empty() {
                let mut best_i = 0usize;
                for i in 1..ready.len() {
                    if self.entries[&ready[i]].outranks(&self.entries[&ready[best_i]]) {
                        best_i = i;
                    }
                }
                let id = ready.swap_remove(best_i);
                let e = &self.entries[&id];
                included.insert(id);
                selected.push(e.tx.clone());
                if let Some(ch) = self.children.get(&id) {
                    for &c in ch {
                        if let Some(cnt) = rem.get_mut(&c) {
                            *cnt = cnt.saturating_sub(1);
                            if *cnt == 0 {
                                rem.remove(&c);
                                ready.push(c);
                            }
                        }
                    }
                }
            }
            bytes_used = bytes_used.saturating_add(pkg_raw_bytes);
            inputs_used = inputs_used.saturating_add(pkg_in);
            outputs_used = outputs_used.saturating_add(pkg_out);
            groups_used = groups_used.saturating_add(pkg_grp);
            selected_fees = selected_fees.saturating_add(pkg_fee_u64);
        }

        report.bytes_used = bytes_used;
        report.bytes_remaining = MAX_BLOCK_BYTES.saturating_sub(bytes_used);
        report.normal_txs_used = selected.len();
        report.normal_txs_remaining = MAX_NORMAL_TX_PER_BLOCK.saturating_sub(selected.len());
        report.inputs_used = inputs_used;
        report.inputs_remaining = MAX_INPUTS_PER_BLOCK.saturating_sub(inputs_used);
        report.outputs_used_incl_coinbase = outputs_used;
        report.outputs_remaining = MAX_OUTPUTS_PER_BLOCK.saturating_sub(outputs_used);
        report.auth_groups_used = groups_used;
        report.auth_groups_remaining = MAX_AUTH_GROUPS_PER_BLOCK.saturating_sub(groups_used);
        if report.first_limiting_resource.is_empty() {
            report.first_limiting_resource = "none".to_string();
        }
        (selected, report, selected_fees)
    }

    /// Builds a valid local mining block template and returns exact `TemplateCapacityReport`.
    /// Capacity skips NEVER evict the skipped transaction; lower-ranked fitting txs are still considered.
    pub fn build_mining_template_with_report(
        &self,
        view: &dyn ChainReadView,
        recent_timestamps: &[u64],
        miner_owner: Hash384,
        extra_nonce: u64,
        timestamp: u64,
    ) -> (Block, TemplateCapacityReport) {
        let (selected, report, _fees) =
            self.select_topological_entries(exact_block_base_bytes(1), 1);
        let blk = build_block_template_from_view(
            view,
            recent_timestamps,
            selected,
            miner_owner,
            extra_nonce,
            timestamp,
        );
        (blk, report)
    }

    /// Computes transparent, outlier-resistant quantile fee tiers scaled to `framed_bytes`.
    /// When the mempool fits cleanly in a single block (< 50% occupancy), returns the consensus minimum
    /// Aligned with CPFP ancestor-package block selection honoring ALL five block resource caps:
    /// bytes, normal tx count, inputs, outputs, and authorization groups (O04).
    /// Estimates never promise next-block inclusion.
    pub fn estimate_fee_tiers(&self, framed_bytes: usize) -> FeeTierEstimate {
        self.estimate_fee_tiers_with_payouts(framed_bytes, 1)
    }

    pub fn estimate_fee_tiers_with_payouts(
        &self,
        framed_bytes: usize,
        payout_count: usize,
    ) -> FeeTierEstimate {
        let min_f = upow_primitives::minimum_fee(framed_bytes);
        let occ_cnt = (self.entries.len().saturating_mul(100)) / self.cfg.max_tx_count.max(1);
        let occ_bytes = (self.tracked_bytes.saturating_mul(100)) / self.cfg.max_bytes.max(1);
        let occ = occ_cnt.max(occ_bytes).min(100) as u8;

        let base_bytes = exact_block_base_bytes(payout_count.max(1));
        let (selected, cap_report, _total_fees) =
            self.select_topological_entries(base_bytes, payout_count.max(1));
        let overflows_block = selected.len() < self.entries.len()
            || cap_report.skipped_tx_count > 0
            || cap_report.skipped_bytes > 0
            || cap_report.skipped_inputs > 0
            || cap_report.skipped_outputs > 0
            || cap_report.skipped_auth_groups > 0;

        if !overflows_block && occ < 50 {
            return FeeTierEstimate {
                framed_bytes,
                min_consensus_uni: min_f,
                economy_uni: min_f,
                normal_uni: min_f,
                priority_uni: min_f,
                occupancy_pct: occ,
                note: "Quiet mempool estimate only; inclusion depends on miner selection and future arrivals.".into(),
            };
        }

        let (normal_mult, prio_mult) = if occ >= 80 {
            (2u64, 4u64)
        } else if occ >= 50 {
            (1u64, 2u64)
        } else {
            (1u64, 1u64)
        };

        // Compute effective fee-per-byte rates across selected CPFP packages honoring all 5 caps.
        let mut rates: Vec<(u64, u64)> = selected
            .iter()
            .filter_map(|tx| {
                let raw = tx.encode_framed().ok()?;
                let tid = upow_crypto::tx_id(&tx.body.encode().ok()?);
                let entry = self.entries.get(&tid)?;
                Some((entry.fee, raw.len().max(1) as u64))
            })
            .collect();
        // Sort ascending by fee/byte rate so index 0 is the inclusion cutoff and 75% is top quartile.
        rates.sort_by(|a, b| {
            (u128::from(a.0) * u128::from(b.1)).cmp(&(u128::from(b.0) * u128::from(a.1)))
        });

        let scale_rate = |(fee, bytes): (u64, u64)| -> u64 {
            let num = u128::from(fee).saturating_mul(u128::from(framed_bytes.max(1) as u64));
            let den = u128::from(bytes.max(1));
            num.div_ceil(den).min(u128::from(u64::MAX)) as u64
        };

        let (cutoff_uni, top25_uni) = if !rates.is_empty() {
            let cut = scale_rate(rates[0]);
            let t25 = scale_rate(rates[(rates.len() * 3) / 4]);
            (cut, t25)
        } else {
            (min_f, min_f)
        };

        let economy_uni = min_f.max(cutoff_uni);
        let normal_uni = economy_uni
            .max(cutoff_uni.saturating_mul(115) / 100)
            .max(min_f.saturating_mul(normal_mult));
        let priority_uni = normal_uni
            .max(top25_uni.saturating_mul(125) / 100)
            .max(min_f.saturating_mul(prio_mult));

        FeeTierEstimate {
            framed_bytes,
            min_consensus_uni: min_f,
            economy_uni,
            normal_uni,
            priority_uni,
            occupancy_pct: occ,
            note: "CPFP-aligned estimate honoring bytes/tx/input/output/auth caps; inclusion is not guaranteed.".into(),
        }
    }

    /// Builds a valid local mining template that splits `block_subsidy + fees` proportionally
    /// across `payouts` (coalescing duplicate owners, capping at `MAX_COINBASE_OUTPUTS`).
    pub fn build_mining_template_with_payouts(
        &self,
        view: &dyn ChainReadView,
        recent_timestamps: &[u64],
        payouts: &[(Hash384, u64)],
        extra_nonce: u64,
        timestamp: u64,
    ) -> Block {
        let mut unique_owners = std::collections::BTreeSet::new();
        for &(owner, weight) in payouts {
            if weight > 0 {
                unique_owners.insert(owner);
            }
        }
        let payout_count = unique_owners.len().clamp(1, MAX_COINBASE_OUTPUTS);
        let (selected, _report, selected_fees) =
            self.select_topological_entries(exact_block_base_bytes(payout_count), payout_count);

        let height = view.tip().height.saturating_add(1);
        let total = block_subsidy(height).saturating_add(selected_fees);
        let coinbase_outputs = split_coinbase_reward_proportional(total, payouts);
        build_multi_output_block_template_from_view(
            view,
            recent_timestamps,
            selected,
            coinbase_outputs,
            extra_nonce,
            timestamp,
        )
    }

    /// Reserve every possible beneficiary before selection. Allocate once using only included fees.
    pub fn build_pool_template(
        &self, view: &dyn ChainReadView, timestamps: &[u64], owners: usize,
        extra_nonce: u64, timestamp: u64,
        allocate: impl FnOnce(u64) -> Vec<upow_primitives::TxOutput>,
    ) -> Option<Block> {
        if !(1..=MAX_COINBASE_OUTPUTS).contains(&owners) { return None; }
        let (selected, _, fees) = self.select_topological_entries(exact_block_base_bytes(owners), owners);
        let reward = block_subsidy(view.tip().height.checked_add(1)?).checked_add(fees)?;
        let outputs = allocate(reward);
        if outputs.is_empty() || outputs.len() > owners
            || outputs.iter().any(|o| o.amount == 0)
            || outputs.iter().try_fold(0u64, |a,o| a.checked_add(o.amount))? != reward {
            return None;
        }
        Some(build_multi_output_block_template_from_view(view, timestamps, selected, outputs, extra_nonce, timestamp))
    }

    /// Returns a bounded, fee-rate-ordered in-memory snapshot of pending mempool entries (zero disk I/O).
    pub fn list_txs(&self, offset: usize, limit: usize) -> Vec<MempoolTxSummary> {
        let mut ordered: Vec<&MempoolEntry> = self.entries.values().collect();
        ordered.sort_by(|a, b| {
            if a.txid == b.txid {
                std::cmp::Ordering::Equal
            } else if a.outranks(b) {
                std::cmp::Ordering::Less
            } else {
                std::cmp::Ordering::Greater
            }
        });
        let cap = limit.clamp(1, 50);
        ordered
            .into_iter()
            .skip(offset)
            .take(cap)
            .map(|e| MempoolTxSummary {
                txid: e.txid.to_hex(),
                witness_id: e.witness_id.to_hex(),
                raw_bytes: e.raw_bytes.len(),
                fee_atomic: e.fee.to_string(),
                burn_atomic: e.burn.to_string(),
                input_count: e.input_count,
                output_count: e.output_count,
                confirmations: 0,
                admitted_unix_ms: e.admitted_unix_ms,
                admitted_height: e.admitted_height,
                state: "mempool_pending".into(),
            })
            .collect()
    }
}
