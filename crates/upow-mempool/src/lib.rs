#![forbid(unsafe_code)]

//! Bounded confirmed-only mempool (`UPOW-TESTNET-1`).
//!
//! Security & design rules:
//! - Reuses `upow_consensus::validate_normal_tx_against_view` (ZERO duplicated consensus rules).
//! - Confirmed-only inputs against `ChainReadView` at prospective `tip.height + 1`.
//! - Rejects coinbase transactions and enforces no-RBF v1 (first admitted conflict wins).
//! - Deduplicates by BOTH `TxID` and `WitnessID` (a mutated witness NEVER replaces a valid tx).
//! - Checked `u128` cross-product fee-per-byte ordering + deterministic `TxID` tie-break.
//! - Tracks raw bytes + conservative in-memory struct/map overhead.
//! - Local policy ONLY: never blocks valid canonical consensus blocks.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use thiserror::Error;
use upow_consensus::{
    block_subsidy, build_block_template_from_view, build_multi_output_block_template_from_view,
    split_coinbase_reward_proportional, validate_normal_tx_against_view, ChainReadView,
    ConsensusError,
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
            ttl: Duration::from_secs(3600),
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
            ttl: Duration::from_secs(3600),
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
            ttl: Duration::from_secs(3600),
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
    #[error("conflicting spend of outpoint already in mempool (no-RBF v1)")]
    ConflictNoRbf { existing_txid: Hash384 },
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
    input_count: usize,
    output_count: usize,
    auth_group_count: usize,
    tracked_bytes: usize,
    admitted_at: Instant,
    admitted_unix_ms: u64,
    admitted_tip: Hash384,
    admitted_height: u64,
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
            .filter(|(_, e)| now.saturating_duration_since(e.admitted_at) >= self.cfg.ttl)
            .map(|(k, _)| *k)
            .collect();
        let n = expired.len();
        let tip_h = self.last_tip_height;
        for tid in expired {
            self.remove_entry(&tid);
            self.record_event(tid.to_hex(), "evicted", "ttl_expired", tip_h);
        }
        n
    }

    fn remove_entry(&mut self, tid: &Hash384) -> Option<MempoolEntry> {
        let e = self.entries.remove(tid)?;
        self.by_witness.remove(&e.witness_id);
        for op in &e.inputs {
            if self.conflicts.get(op) == Some(tid) {
                self.conflicts.remove(op);
            }
        }
        self.tracked_bytes = self.tracked_bytes.saturating_sub(e.tracked_bytes);
        Some(e)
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

        // First-seen conflict check (no-RBF v1) BEFORE expensive ML-DSA-44 verification!
        for inp in &nb.inputs {
            if let Some(&existing_txid) = self.conflicts.get(&inp.outpoint) {
                self.record_event(
                    tid.to_hex(),
                    "rejected",
                    format!("conflict_no_rbf:{}", &existing_txid.to_hex()[..16]),
                    view.tip().height,
                );
                return Err(MempoolError::ConflictNoRbf { existing_txid });
            }
        }

        // Shared single-source consensus validation (confirmed-only at prospective tip.height + 1).
        let spend_height = view
            .tip()
            .height
            .checked_add(1)
            .ok_or(ConsensusError::AmountOverflow)?;
        let validated = match validate_normal_tx_against_view(view, &tx, spend_height) {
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
            input_count,
            output_count,
            auth_group_count,
            tracked_bytes: tracked,
            admitted_at: now,
            admitted_unix_ms,
            admitted_tip: view.tip().block_id,
            admitted_height: view.tip().height,
        };

        // Decide all victims before mutating the pool. A failed bid must never
        // evict cheaper payments when the remaining space would still be too small.
        let mut victims = Vec::new();
        let mut bytes = self.tracked_bytes.saturating_add(candidate.tracked_bytes);
        let mut count = self.entries.len() + 1;
        if count > self.cfg.max_tx_count || bytes > self.cfg.max_bytes {
            let mut ranked: Vec<_> = self.entries.values().collect();
            ranked.sort_unstable_by(|a,b| {
                if a.txid == b.txid { std::cmp::Ordering::Equal }
                else if a.outranks(b) { std::cmp::Ordering::Greater }
                else { std::cmp::Ordering::Less }
            });
            for entry in ranked {
                if !candidate.outranks(entry) { break; }
                victims.push(entry.txid);
                count -= 1;
                bytes = bytes.saturating_sub(entry.tracked_bytes);
                if count <= self.cfg.max_tx_count && bytes <= self.cfg.max_bytes { break; }
            }
            if count > self.cfg.max_tx_count || bytes > self.cfg.max_bytes {
                self.record_event(tid.to_hex(), "rejected", "mempool_full", view.tip().height);
                return Err(MempoolError::MempoolFull);
            }
        }
        let mut evicted_txids = Vec::new();
        for victim in victims {
            self.remove_entry(&victim);
            let id = victim.to_hex();
            self.record_event(id.clone(), "evicted", "fee_eviction", view.tip().height);
            evicted_txids.push(id);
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
        for op in &candidate.inputs {
            self.conflicts.insert(*op, tid);
        }
        self.by_witness.insert(wid, tid);
        self.tracked_bytes = self.tracked_bytes.saturating_add(candidate.tracked_bytes);
        self.entries.insert(tid, candidate);
        self.last_tip_id = view.tip().block_id;
        self.last_tip_height = view.tip().height;
        self.record_event(tid.to_hex(), "admitted", "ok", view.tip().height);
        Ok(receipt)
    }

    /// Reconciles mempool after a newly committed active tip or reorg.
    /// - Revalidates every existing entry against the new confirmed `ChainReadView` (handles
    ///   confirmations, conflicts, maturity changes, AND `created_height` signature invalidation!).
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
        let existing_ids: Vec<Hash384> = self.entries.keys().copied().collect();
        for tid in existing_ids {
            let err_opt = if let Some(entry) = self.entries.get(&tid) {
                validate_normal_tx_against_view(view, &entry.tx, spend_height).err()
            } else {
                None
            };
            if let Some(err) = err_opt {
                self.remove_entry(&tid);
                let reason = match err {
                    ConsensusError::MissingInput => "confirmed_or_spent",
                    other => {
                        self.record_event(
                            tid.to_hex(),
                            "evicted",
                            format!("reorg_invalid:{other}"),
                            tip_h,
                        );
                        stats.removed_confirmed_or_invalid += 1;
                        continue;
                    }
                };
                self.record_event(tid.to_hex(), "confirmed", reason, tip_h);
                stats.removed_confirmed_or_invalid += 1;
            } else if let Some(entry) = self.entries.get_mut(&tid) {
                entry.admitted_tip = view.tip().block_id;
                entry.admitted_height = tip_h;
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

    /// Atomically persists bounded raw mempool transactions to disk for restart recovery (O03).
    pub fn save_snapshot(&self, path: &std::path::Path) -> std::io::Result<usize> {
        use std::io::Write;
        const MAGIC: &[u8; 8] = b"UPOWMP01";
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| std::path::Path::new("."));
        std::fs::create_dir_all(parent)?;
        let mut buf: Vec<u8> = Vec::with_capacity(12 + self.tracked_bytes.min(8 * 1024 * 1024));
        buf.extend_from_slice(MAGIC);
        let mut count: u32 = 0;
        buf.extend_from_slice(&0u32.to_le_bytes());
        for entry in self.entries.values() {
            let raw = match entry.tx.encode_framed() {
                Ok(r) => r,
                Err(_) => continue,
            };
            if buf.len().saturating_add(4 + raw.len()) > self.cfg.max_bytes {
                break;
            }
            let len = match u32::try_from(raw.len()) {
                Ok(l) => l,
                Err(_) => continue,
            };
            buf.extend_from_slice(&len.to_le_bytes());
            buf.extend_from_slice(&raw);
            count += 1;
        }
        buf[8..12].copy_from_slice(&count.to_le_bytes());
        let tmp_path = path.with_extension("bin.tmp");
        {
            let mut f = std::fs::File::create(&tmp_path)?;
            f.write_all(&buf)?;
            f.sync_all()?;
        }
        let _ = std::fs::rename(&tmp_path, path)?;
        Ok(count as usize)
    }

    /// Reloads a bounded mempool snapshot and revalidates every transaction against `view` (O03).
    pub fn load_and_revalidate(
        &mut self,
        path: &std::path::Path,
        view: &dyn ChainReadView,
        now: Instant,
    ) -> (usize, usize) {
        const MAGIC: &[u8; 8] = b"UPOWMP01";
        let Ok(bytes) = std::fs::read(path) else {
            return (0, 0);
        };
        if bytes.len() < 12 || &bytes[..8] != MAGIC || bytes.len() > self.cfg.max_bytes + 12 {
            return (0, 0);
        }
        let count = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]) as usize;
        let mut pos = 12usize;
        let mut admitted = 0usize;
        let mut rejected = 0usize;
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

        let mut selected = Vec::new();
        let mut bytes_used = exact_block_base_bytes(1);
        let mut inputs_used = 0usize;
        let mut outputs_used = 1usize; // coinbase output
        let mut groups_used = 0usize;
        let mut report = TemplateCapacityReport::default();

        for e in ordered {
            let cap_tx = selected.len() >= MAX_NORMAL_TX_PER_BLOCK;
            let cap_bytes = bytes_used.saturating_add(e.raw_bytes.len()) > MAX_BLOCK_BYTES;
            let cap_in = inputs_used.saturating_add(e.input_count) > MAX_INPUTS_PER_BLOCK;
            let cap_out = outputs_used.saturating_add(e.output_count) > MAX_OUTPUTS_PER_BLOCK;
            let cap_grp = groups_used.saturating_add(e.auth_group_count) > MAX_AUTH_GROUPS_PER_BLOCK;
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
                continue;
            }
            // Note: `e.raw_bytes` is already canonical framed tx encoding (no extra +4 prefix in Block::encode!).
            bytes_used = bytes_used.saturating_add(e.raw_bytes.len());
            inputs_used = inputs_used.saturating_add(e.input_count);
            outputs_used = outputs_used.saturating_add(e.output_count);
            groups_used = groups_used.saturating_add(e.auth_group_count);
            selected.push(e.tx.clone());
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

    /// Computes transparent size-based fee tiers from local mempool occupancy (never skewed by outliers).
    pub fn estimate_fee_tiers(&self, framed_bytes: usize) -> FeeTierEstimate {
        let min_f = upow_primitives::minimum_fee(framed_bytes);
        let occ_cnt = (self.entries.len().saturating_mul(100)) / self.cfg.max_tx_count.max(1);
        let occ_bytes = (self.tracked_bytes.saturating_mul(100)) / self.cfg.max_bytes.max(1);
        let occ = occ_cnt.max(occ_bytes).min(100) as u8;
        let (normal_mult, prio_mult) = if occ >= 80 {
            (2u64, 4u64)
        } else if occ >= 50 {
            (1u64, 2u64)
        } else {
            (1u64, 1u64)
        };
        FeeTierEstimate {
            framed_bytes,
            min_consensus_uni: min_f,
            economy_uni: min_f,
            normal_uni: min_f.saturating_mul(normal_mult),
            priority_uni: min_f.saturating_mul(prio_mult),
            occupancy_pct: occ,
            note: "Higher fees only improve template ordering under congestion; they never restart an idle chain or speed up empty blocks.".into(),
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

        let mut unique_owners = std::collections::BTreeSet::new();
        for &(owner, weight) in payouts {
            if weight > 0 {
                unique_owners.insert(owner);
            }
        }
        let payout_count = unique_owners.len().clamp(1, MAX_COINBASE_OUTPUTS);

        let mut selected = Vec::new();
        // Exact canonical base block size (no hardcoded 1024 reserve, no +4 double count).
        let mut bytes_used = exact_block_base_bytes(payout_count);
        let mut inputs_used = 0usize;
        let mut outputs_used = payout_count;
        let mut groups_used = 0usize;
        let mut selected_fees = 0u64;
        for e in ordered {
            if selected.len() >= MAX_NORMAL_TX_PER_BLOCK {
                break;
            }
            if bytes_used.saturating_add(e.raw_bytes.len()) > MAX_BLOCK_BYTES
                || inputs_used.saturating_add(e.input_count) > MAX_INPUTS_PER_BLOCK
                || outputs_used.saturating_add(e.output_count) > MAX_OUTPUTS_PER_BLOCK
                || groups_used.saturating_add(e.auth_group_count) > MAX_AUTH_GROUPS_PER_BLOCK
            {
                continue;
            }
            bytes_used = bytes_used.saturating_add(e.raw_bytes.len());
            inputs_used = inputs_used.saturating_add(e.input_count);
            outputs_used = outputs_used.saturating_add(e.output_count);
            groups_used = groups_used.saturating_add(e.auth_group_count);
            selected_fees = selected_fees.saturating_add(e.fee);
            selected.push(e.tx.clone());
        }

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
