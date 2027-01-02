//! Live multi-peer node orchestration (`UPOW-TESTNET-1`).
//!
//! Architecture (deadlock-free DAG):
//! - Single-writer `StoreActor` on a dedicated OS thread owns `SqliteChainStore`, `BlockSpool`,
//!   `SyncEngine`, and `Mempool`. Receives bounded `ActorCmd` (`mpsc` cap = 64).
//! - Global `PowScheduler` owns exactly **1** `128 MiB` `ConsensusPowScratch` (shared by header
//!   verification, block apply/reorg via `with_scratch_blocking`, and explicit opt-in local mining).
//! - `PqTlsTransport` (TLS 1.3 + SecP384r1MLKEM1024 + mutual ML-DSA-87) TCP listener + manual peer dialer run on `tokio`, relaying headers,
//!   requested blocks, and admitted transactions.
//! - `upow-api` calls strictly bounded `NodeHandle` async methods (zero direct DB access).

use std::collections::{HashMap, VecDeque};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rand::RngCore;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, oneshot, watch, Notify};
use upow_consensus::{ChainManifest, ChainReadView, ConsensusError};
use upow_crypto::{block_id, owner_commitment, tx_id};
use upow_mempool::{AdmitReceipt, Mempool, MempoolConfig, MempoolError, MempoolStatus, MempoolTxSummary};
use upow_net::{
    Envelope, HelloMsg, NetMessage, NodeIdentity, NotFoundReason, PeerId, PeerLimits,
    PeerRegistry, PqTlsTransport, RejectCode, TransportBindContext, HANDSHAKE_TIMEOUT,
    IDLE_TIMEOUT, MAX_HEADERS_PER_MSG, P2P_PROTOCOL_VERSION, SERVICE_ARCHIVE, SERVICE_PRUNED,
    SERVICE_TX_RELAY, SMALL_MSG_TIMEOUT,
};
use upow_pow::evaluate_consensus_header_pow;
use upow_primitives::{Block, BlockHeader, Hash384, OutPoint, TxBody, MAX_BLOCK_BYTES};
use upow_storage::{
    BlockSpool, ErrorClass, SqliteChainStore, StorageError, StorageProfile, ValidationOrigin,
    HEADER_STATUS_INVALID_CONSENSUS,
};

use crate::pow_scheduler::{PowPriority, PowScheduler, PowSchedulerConfig};
use crate::sync::{BodySyncPlan, HeaderAdmitOutcome, SyncEngine, SyncError, TipSummaryJson};

/// Manual connections in the pilot are limited to loopback, LAN and private overlays.
pub fn is_private_pilot_peer(peer: SocketAddr) -> bool {
    peer.port() != 0
        && match peer.ip() {
            std::net::IpAddr::V4(ip) => {
                let [a, b, ..] = ip.octets();
                ip.is_loopback() || ip.is_private() || (a == 100 && (64..=127).contains(&b))
            }
            std::net::IpAddr::V6(ip) => ip.is_loopback() || ip.is_unique_local(),
        }
}

const ACTOR_QUEUE_CAP: usize = 64;
const PEER_OUT_QUEUE_CAP: usize = 64;
const MAX_BRANCH_SYNC_DEPTH: usize = 512;
const MAX_TX_SCAN_BLOCKS: u64 = 512;
const MAX_NODE_EVENTS: usize = 1024;

fn unix_now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn unix_now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn generate_boot_id() -> String {
    let mut b = [0u8; 8];
    rand::rngs::OsRng.fill_bytes(&mut b);
    hex::encode(b)
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NodeEvent {
    pub seq: u64,
    pub unix_ms: u64,
    pub boot_id: String,
    pub event_type: String,
    pub payload: serde_json::Value,
}

#[derive(Default)]
struct NodeEventLog {
    next_seq: u64,
    events: VecDeque<NodeEvent>,
}

impl NodeEventLog {
    fn push(&mut self, boot_id: &str, event_type: &str, payload: serde_json::Value) {
        if self.events.len() >= MAX_NODE_EVENTS {
            self.events.pop_front();
        }
        self.next_seq = self.next_seq.saturating_add(1);
        self.events.push_back(NodeEvent {
            seq: self.next_seq,
            unix_ms: unix_now_ms(),
            boot_id: boot_id.to_string(),
            event_type: event_type.to_string(),
            payload,
        });
    }

    fn list_since(&self, since_seq: u64, limit: usize) -> Vec<NodeEvent> {
        let cap = limit.clamp(1, MAX_NODE_EVENTS);
        self.events
            .iter()
            .filter(|e| e.seq > since_seq)
            .take(cap)
            .cloned()
            .collect()
    }
}

pub fn compute_sync_stage(
    peer_count: usize,
    active_height: u64,
    active_tip_id: &str,
    candidate_header_tip: Option<&TipSummaryJson>,
) -> String {
    if peer_count == 0 {
        return "no_peers".into();
    }
    match candidate_header_tip {
        Some(cand) if cand.id != active_tip_id => {
            if cand.height > active_height.saturating_add(1) {
                "header_sync".into()
            } else {
                "body_validation".into()
            }
        }
        _ => "synced".into(),
    }
}

#[derive(Clone, Debug)]
pub struct NodeConfig {
    pub data_dir: PathBuf,
    pub profile: StorageProfile,
    pub owner_index_enabled: bool,
    pub archive_enabled: bool,
    pub prune_horizon: Option<u64>,
    pub listen_addr: SocketAddr,
    pub initial_peers: Vec<SocketAddr>,
    pub spool_max_bytes: u64,
    pub sync_interval: Duration,
    pub mempool_config: MempoolConfig,
    pub pow_config: PowSchedulerConfig,
    pub peer_limits: PeerLimits,
    /// Optional clock override for deterministic pilot tests (soft-future checks only).
    pub clock_override_unix: Option<Arc<AtomicU64>>,
}

impl NodeConfig {
    pub fn for_profile(
        data_dir: PathBuf,
        listen_addr: SocketAddr,
        profile: StorageProfile,
    ) -> Self {
        let (mempool_config, pow_config, peer_limits) = match profile {
            StorageProfile::LowMem1GiB => (
                MempoolConfig::low_mem_1gib(),
                PowSchedulerConfig::low_mem_1gib(),
                PeerLimits::low_mem_1gib(),
            ),
            StorageProfile::Balanced2GiB => (
                MempoolConfig::balanced_2gib(),
                PowSchedulerConfig::balanced_2gib(),
                PeerLimits::balanced_2gib(),
            ),
            StorageProfile::Desktop => (
                MempoolConfig::desktop(),
                PowSchedulerConfig::desktop(),
                PeerLimits::desktop(),
            ),
        };
        Self {
            data_dir,
            profile,
            owner_index_enabled: true,
            archive_enabled: true,
            prune_horizon: None,
            listen_addr,
            initial_peers: Vec::new(),
            spool_max_bytes: profile.default_spool_bytes(),
            sync_interval: Duration::from_millis(250),
            mempool_config,
            pow_config,
            peer_limits,
            clock_override_unix: None,
        }
    }

    pub fn pilot_low1g(data_dir: PathBuf, listen_addr: SocketAddr) -> Self {
        Self::for_profile(data_dir, listen_addr, StorageProfile::LowMem1GiB)
    }
}

#[derive(Debug, Error)]
pub enum NodeError {
    #[error("storage error: {0}")]
    Storage(#[from] StorageError),
    #[error("sync error: {0}")]
    Sync(#[from] SyncError),
    #[error("mempool error: {0}")]
    Mempool(#[from] MempoolError),
    #[error("consensus error: {0}")]
    Consensus(#[from] ConsensusError),
    #[error("network error: {0}")]
    Network(String),
    #[error("node backpressure: {0}")]
    Backpressure(&'static str),
    #[error("owner index disabled")]
    IndexDisabled,
    #[error("stale pagination cursor")]
    StaleCursor,
    #[error("pruned")]
    Pruned,
    #[error("not found")]
    NotFound,
    #[error("quarantined or poisoned store")]
    NotReady,
    #[error("node actor stopped")]
    Stopped,
}

pub const HEALTH_SCHEMA_V1: &str = "upow-health-v1";
pub const PEER_PING_INTERVAL: Duration = Duration::from_secs(30);
pub const PEER_PING_DEADLINE: Duration = Duration::from_secs(10);
pub const PEER_CHAIN_CHECK_INTERVAL: Duration = Duration::from_secs(45);
pub const PEER_FRESH_WINDOW: Duration = Duration::from_secs(180);

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct TransportLivenessView {
    pub connected_peers: usize,
    pub responsive_peers: usize,
    pub last_pong_unix: Option<u64>,
    pub last_pong_age_ms: Option<u64>,
    pub last_chain_check_unix: Option<u64>,
    pub last_chain_check_age_ms: Option<u64>,
    pub last_accepted_block_unix: Option<u64>,
    pub chain_evidence: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct HealthContractV1 {
    pub schema: String,
    pub read_ready: bool,
    pub tx_ready: bool,
    pub work_ready: bool,
    pub stale: bool,
    pub stale_reason: String,
    pub recovery_hint: String,
    pub observation_confidence: String,
    pub local_storage_health: String,
    pub candidate_diverged: bool,
    pub archive_coverage: String,
    pub clock_skew_secs: Option<i64>,
    pub transport_liveness: TransportLivenessView,
    pub build_version: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NodeStatusView {
    pub network: String,
    pub chain_id: String,
    pub genesis_id: String,
    pub protocol_version: u16,
    pub node_version: String,
    pub resource_profile: String,
    pub active_tip: TipSummaryJson,
    pub candidate_header_tip: Option<TipSummaryJson>,
    pub validation_origin: String,
    pub ready: bool,
    pub archive_enabled: bool,
    pub pruned_below_height: u64,
    pub owner_index_enabled: bool,
    pub peer_count: usize,
    #[serde(default)]
    pub configured_peer_count: usize,
    pub orphan_count: usize,
    pub deferred_future_count: usize,
    pub spool_used_bytes: u64,
    pub spool_max_bytes: u64,
    pub state_version: u64,
    pub storage_revision: u64,
    pub poisoned: bool,
    pub last_error: Option<String>,
    #[serde(default)]
    pub last_prune_error: Option<String>,
    #[serde(default)]
    pub prune_error_count: u64,
    #[serde(default)]
    pub boot_id: String,
    #[serde(default)]
    pub sync_stage: String,
    #[serde(default)]
    pub active_nodes_count: usize,
    #[serde(default)]
    pub active_nodes_scope: String,
    #[serde(default)]
    pub best_peer_work_hex: String,
    #[serde(default)]
    pub last_fresh_contact_unix: Option<u64>,
    #[serde(default)]
    pub last_transport_pong_unix: Option<u64>,
    #[serde(default)]
    pub last_chain_check_unix: Option<u64>,
    #[serde(default)]
    pub last_accepted_block_unix: Option<u64>,
    #[serde(default)]
    pub responsive_peer_count: usize,
    #[serde(default)]
    pub chain_agreement_evidence: String,
    #[serde(default)]
    pub storage_health: String,
    #[serde(default)]
    pub stalled: bool,
    #[serde(default)]
    pub target_block_spacing_secs: u64,
    #[serde(default)]
    pub daa_elapsed_secs: u64,
    #[serde(default)]
    pub daa_mtp_secs: u64,
    #[serde(default)]
    pub health: HealthContractV1,
}

/// Authoritative backend rolling wall-clock network hashrate view (Section 8).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NetworkHashrateView {
    pub display_state: String, // "live" | "estimating" | "no_recent_blocks" | "stale"
    pub estimated_hps: Option<f64>,
    pub observed_window_work_per_sec: Option<f64>,
    pub last_active_sample_hps: Option<f64>,
    pub last_active_sample_window: Option<String>,
    pub sample_count: usize,
    pub window_secs: u64,
    pub tip_height: u64,
    pub tip_age_secs: u64,
    pub last_observed_unix: Option<u64>,
    pub target_block_spacing_secs: u64,
    pub actual_avg_block_secs: Option<f64>,
    pub confidence: String, // "high" | "medium" | "low" | "none"
    pub source_health: String,
    pub scope_note: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ChainTipView {
    pub active_tip: TipSummaryJson,
    pub total_minted_atomic: String,
    pub total_burned_atomic: String,
    pub circulating_atomic: String,
    pub state_version: u64,
    pub storage_revision: u64,
    pub validation_origin: String,
}

#[derive(Clone, Debug)]
pub enum HeaderLookup {
    Height(u64),
    BlockId(Hash384),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HeaderView {
    pub block_id: String,
    pub parent_id: String,
    pub height: u64,
    pub timestamp: u64,
    pub target_hex: String,
    pub work_hex: String,
    pub cum_work_hex: String,
    pub status: String,
    pub state_version: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BlockMetaView {
    pub block_id: String,
    pub parent_id: String,
    pub height: u64,
    pub timestamp: u64,
    pub tx_count: usize,
    pub raw_bytes: usize,
    pub state_version: u64,
    pub status: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UtxoView {
    pub txid: String,
    pub vout: u32,
    pub amount_atomic: String,
    pub owner: String,
    pub created_height: u64,
    pub is_coinbase: bool,
    pub state_version: u64,
    pub tip_id: String,
    pub tip_height: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct OwnerUtxoItem {
    pub txid: String,
    pub vout: u32,
    pub amount_atomic: String,
    pub created_height: u64,
    pub is_coinbase: bool,
    #[serde(default)]
    pub unconfirmed: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct OwnerUtxoPageView {
    pub owner: String,
    pub tip_id: String,
    pub tip_height: u64,
    pub state_version: u64,
    pub items: Vec<OwnerUtxoItem>,
    pub next_cursor: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct OwnerActivityItem {
    pub txid: String,
    pub kind: String, // "incoming" | "outgoing" | "reward"
    pub net_atomic: String,
    pub received_atomic: String,
    pub height: u64,
    pub block_id: String,
    pub confirmations: u64,
    pub fee_atomic: String,
    pub burn_atomic: String,
    #[serde(default)]
    pub timestamp: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct OwnerActivityPageView {
    pub owner: String,
    pub tip_height: u64,
    pub tip_id: String,
    pub state_version: u64,
    pub pruned_below_height: u64,
    pub history_from_height: u64,
    pub history_complete: bool,
    pub next_offset: Option<u64>,
    pub source: String,
    pub activity: Vec<OwnerActivityItem>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RecentBlockSummary {
    pub height: u64,
    pub block_id: String,
    pub parent_id: String,
    pub timestamp: u64,
    pub cum_work_hex: String,
    pub target_hex: String,
    pub tx_count: Option<usize>,
    pub raw_bytes: Option<usize>,
    pub pruned: bool,
    pub miner_owner_hex: Option<String>,
    pub reward_atomic: Option<String>,
    #[serde(default)]
    pub total_fees_atomic: String,
    #[serde(default)]
    pub total_burn_atomic: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RecentBlocksPageView {
    pub tip_height: u64,
    pub tip_id: String,
    pub pruned_below_height: u64,
    pub archive_enabled: bool,
    pub blocks: Vec<RecentBlockSummary>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BlockDetailTxItem {
    pub txid: String,
    pub kind: String,
    pub sender_owners_hex: Vec<String>,
    pub outputs: Vec<(String, String)>,
    pub transferred_atomic: String,
    pub fee_atomic: String,
    pub burn_atomic: String,
    #[serde(default)]
    pub tx_version: u16,
    #[serde(default)]
    pub witness_kind: String,
    #[serde(default)]
    pub badges: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BlockDetailView {
    pub height: u64,
    pub block_id: String,
    pub parent_id: String,
    pub timestamp: u64,
    pub cum_work_hex: String,
    pub target_hex: String,
    pub pruned: bool,
    pub raw_bytes: Option<usize>,
    pub tx_count: Option<usize>,
    pub confirmations: u64,
    pub miner_owner_hex: Option<String>,
    pub reward_atomic: Option<String>,
    /// Authoritative full-block totals independent of the returned transaction page.
    #[serde(default)]
    pub canonical: bool,
    #[serde(default)]
    pub totals_scope: String, // "full_block" | "indexed_metadata" | "body_unavailable"
    #[serde(default)]
    pub subsidy_atomic: Option<String>,
    #[serde(default)]
    pub total_fees_atomic: Option<String>,
    #[serde(default)]
    pub total_miner_payout_atomic: Option<String>,
    #[serde(default)]
    pub total_burned_atomic: Option<String>,
    #[serde(default)]
    pub burn_op_count: Option<usize>,
    #[serde(default)]
    pub net_supply_change_atomic: Option<String>,
    #[serde(default)]
    pub utilization_pct: Option<String>,
    #[serde(default)]
    pub relative_difficulty: Option<String>,
    pub transactions: Vec<BlockDetailTxItem>,
    pub next_offset: Option<usize>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MempoolTxsPageView {
    pub tip_height: u64,
    pub tip_id: String,
    pub tx_count: usize,
    pub items: Vec<MempoolTxSummary>,
    pub next_offset: Option<usize>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StorageStatusView {
    pub db_role: String,
    pub validation_origin: String,
    pub active_height: u64,
    pub active_tip_id: String,
    pub state_version: u64,
    pub storage_revision: u64,
    pub utxo_count: u64,
    pub header_count: u64,
    pub block_count: u64,
    pub pruned_block_count: u64,
    pub undo_count: u64,
    pub pruned_below_height: u64,
    pub owner_index_enabled: bool,
    pub db_file_bytes: u64,
    pub wal_file_bytes: u64,
    pub shm_file_bytes: u64,
    pub spool_bytes: u64,
    pub page_size: u64,
    pub page_count: u64,
    pub freelist_count: u64,
    pub allocated_bytes: u64,
    pub reusable_bytes: u64,
    #[serde(default)]
    pub canonical_chain_bytes: u64,
    #[serde(default)]
    pub archive_storage_bytes: Option<u64>,
    #[serde(default)]
    pub pruned_storage_bytes: Option<u64>,
    #[serde(default)]
    pub sqlite_files_bytes: Option<u64>,
    #[serde(default)]
    pub total_storage_bytes: Option<u64>,
    #[serde(default)]
    pub spool_bytes_measured: Option<u64>,
    #[serde(default)]
    pub effective_retention_mode: Option<String>,
    #[serde(default)]
    pub measured_at_unix: u64,
    #[serde(default)]
    pub last_prune_error: Option<String>,
    #[serde(default)]
    pub prune_error_count: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TxStatusView {
    pub txid: String,
    pub status: String, // "confirmed" | "pending" | "unknown" | "history_unavailable"
    pub block_id: Option<String>,
    pub block_height: Option<u64>,
    pub confirmations: u64,
    pub in_mempool: bool,
    pub hint_block_on_active_chain: Option<bool>,
    pub tip_id: String,
    pub tip_height: u64,
    pub state_version: u64,
    pub pruned_below_height: u64,
    pub scanned_from_height: u64,
    pub scanned_to_height: u64,
    #[serde(default)]
    pub confirmation_depth: u64,
    #[serde(default)]
    pub first_confirmed_block_height: Option<u64>,
    #[serde(default)]
    pub first_confirmed_block_id: Option<String>,
    #[serde(default)]
    pub first_confirmed_block_time: Option<u64>,
    #[serde(default)]
    pub mempool_admitted_unix_ms: Option<u64>,
    #[serde(default)]
    pub mempool_last_event: Option<String>,
    #[serde(default)]
    pub mempool_last_reason: Option<String>,
}

type MinedBatchReply = oneshot::Sender<Result<(Vec<Hash384>, Vec<BlockHeader>), NodeError>>;
type TemplateBuildReply =
    oneshot::Sender<Result<(Block, upow_primitives::Target256, usize, u64), NodeError>>;

enum ActorCmd {
    Status {
        peer_count: usize,
        reply: oneshot::Sender<Result<NodeStatusView, NodeError>>,
    },
    ChainTip {
        reply: oneshot::Sender<Result<ChainTipView, NodeError>>,
    },
    GetHeader {
        lookup: HeaderLookup,
        reply: oneshot::Sender<Result<Option<HeaderView>, NodeError>>,
    },
    GetBlockMeta {
        bid: Hash384,
        reply: oneshot::Sender<Result<BlockMetaView, NodeError>>,
    },
    GetBlockRaw {
        bid: Hash384,
        reply: oneshot::Sender<Result<Vec<u8>, NodeError>>,
    },
    GetUtxo {
        op: OutPoint,
        reply: oneshot::Sender<Result<Option<UtxoView>, NodeError>>,
    },
    GetTxStatus {
        txid: Hash384,
        hint_block_id: Option<Hash384>,
        hint_height: Option<u64>,
        since_height: Option<u64>,
        reply: oneshot::Sender<Result<TxStatusView, NodeError>>,
    },
    ListOwnerUtxos {
        owner: Hash384,
        limit: usize,
        cursor: Option<String>,
        include_mempool: bool,
        reply: oneshot::Sender<Result<OwnerUtxoPageView, NodeError>>,
    },
    ListOwnerActivity {
        owner: Hash384,
        direction: String,
        offset: usize,
        limit: usize,
        reply: oneshot::Sender<Result<OwnerActivityPageView, NodeError>>,
    },
    ListRecentBlocks {
        before_height: Option<u64>,
        limit: usize,
        reply: oneshot::Sender<Result<RecentBlocksPageView, NodeError>>,
    },
    GetBlockDetail {
        lookup: HeaderLookup,
        offset: usize,
        limit: usize,
        reply: oneshot::Sender<Result<BlockDetailView, NodeError>>,
    },
    ListMempoolTxs {
        offset: usize,
        limit: usize,
        reply: oneshot::Sender<Result<MempoolTxsPageView, NodeError>>,
    },
    MempoolStatus {
        reply: oneshot::Sender<Result<MempoolStatus, NodeError>>,
    },
    MempoolFeeTiers {
        framed_bytes: usize,
        reply: oneshot::Sender<Result<upow_mempool::FeeTierEstimate, NodeError>>,
    },
    SubmitRawTx {
        raw: Vec<u8>,
        source_peer: Option<PeerId>,
        reply: oneshot::Sender<Result<(AdmitReceipt, Vec<u8>), NodeError>>,
    },
    StorageStatus {
        reply: oneshot::Sender<Result<StorageStatusView, NodeError>>,
    },
    HandleGetHeaders {
        locator: Vec<Hash384>,
        stop_id: Hash384,
        reply: oneshot::Sender<Result<NetMessage, NodeError>>,
    },
    HandleGetBlock {
        bid: Hash384,
        reply: oneshot::Sender<Result<NetMessage, NodeError>>,
    },
    HandleGetTx {
        ids: Vec<Hash384>,
        reply: oneshot::Sender<Result<Vec<NetMessage>, NodeError>>,
    },
    AdmitHeaders {
        headers: Vec<BlockHeader>,
        source_peer: PeerId,
        reply: oneshot::Sender<Result<(Vec<Hash384>, bool), NodeError>>,
    },
    IngestBlock {
        block: Option<(Hash384, Vec<u8>)>,
        reply: oneshot::Sender<Result<Option<BlockHeader>, NodeError>>,
    },
    BuildLocator {
        reply: oneshot::Sender<Result<Vec<Hash384>, NodeError>>,
    },
    PlanBodySync {
        reply: oneshot::Sender<Result<BodySyncPlan, NodeError>>,
    },
    MineBlocksLocal {
        count: u64,
        miner_owner: Hash384,
        base_timestamp: Option<u64>,
        reply: MinedBatchReply,
    },
    BuildMiningTemplate {
        payout_owner: Hash384,
        reply: TemplateBuildReply,
    },
    BuildMiningTemplateWithPayouts {
        payouts: std::collections::BTreeMap<Hash384, upow_primitives::U512>,
        reply: TemplateBuildReply,
    },
    CommitMinedBlock {
        block: Block,
        expected_epoch: u64,
        expires_at_unix: u64,
        reply: oneshot::Sender<Result<bool, NodeError>>,
    },
    PruneNow {
        keep_recent: u64,
        reply: oneshot::Sender<Result<u64, NodeError>>,
    },
    ComputeFingerprint {
        reply: oneshot::Sender<Result<Hash384, NodeError>>,
    },
    NetworkHashrate {
        reply: oneshot::Sender<Result<NetworkHashrateView, NodeError>>,
    },
    DrainDeferredAndOrphans,
    Shutdown,
}

struct PeerConnHandle {
    addr: SocketAddr,
    tx: mpsc::Sender<Envelope>,
    close: watch::Sender<bool>,
}

struct NetShared {
    identity: NodeIdentity,
    registry: Mutex<PeerRegistry>,
    peers: Mutex<HashMap<PeerId, PeerConnHandle>>,
    in_flight_blocks: Mutex<HashMap<Hash384, (PeerId, Instant)>>,
    in_flight_headers: Mutex<HashMap<(PeerId, u64), Instant>>,
    req_seq: AtomicU64,
    shutdown: AtomicBool,
    shutdown_notify: Notify,
}

impl NetShared {
    fn next_req_id(&self) -> u64 {
        self.req_seq.fetch_add(1, Ordering::Relaxed) + 1
    }

    fn record_get_headers_req(&self, pid: PeerId, req_id: u64) {
        let now = Instant::now();
        let mut inflight = self.in_flight_headers.lock().unwrap_or_else(|e| e.into_inner());
        inflight.retain(|_, sent| now.saturating_duration_since(*sent) < Duration::from_secs(60));
        if inflight.len() < 1024 {
            inflight.insert((pid, req_id), now);
        }
    }

    fn take_get_headers_req(&self, pid: PeerId, req_id: u64) -> bool {
        let mut inflight = self.in_flight_headers.lock().unwrap_or_else(|e| e.into_inner());
        inflight.remove(&(pid, req_id)).is_some()
    }

    fn peer_count(&self) -> usize {
        self.peers.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    fn peer_ids(&self) -> Vec<PeerId> {
        self.peers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .copied()
            .collect()
    }

    fn connected_peer_addrs(&self) -> Vec<SocketAddr> {
        self.peers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .map(|h| h.addr)
            .collect()
    }

    fn send_to(&self, pid: &PeerId, msg: NetMessage) {
        let env = Envelope {
            req_id: self.next_req_id(),
            msg,
        };
        if let Some(h) = self
            .peers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(pid)
        {
            let _ = h.tx.try_send(env);
        }
    }

    fn broadcast_except(&self, skip: Option<PeerId>, msg: NetMessage) {
        let req_id = self.next_req_id();
        let peers = self.peers.lock().unwrap_or_else(|e| e.into_inner());
        for (pid, h) in peers.iter() {
            if Some(*pid) == skip {
                continue;
            }
            let _ = h.tx.try_send(Envelope {
                req_id,
                msg: msg.clone(),
            });
        }
    }

    fn disconnect_all(&self) {
        let drained: Vec<(PeerId, PeerConnHandle)> = self
            .peers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain()
            .collect();
        for (_, h) in drained {
            h.close.send_replace(true);
        }
    }
}

/// Shareable handle to a running U-PoW node.
#[derive(Clone)]
pub struct NodeHandle {
    actor_tx: mpsc::Sender<ActorCmd>,
    hello_rx: watch::Receiver<HelloMsg>,
    pub(crate) work_updates: watch::Receiver<u64>,
    net: Arc<NetShared>,
    listen_addr: SocketAddr,
    profile: StorageProfile,
    archive_enabled: bool,
    pub(crate) scheduler: PowScheduler,
    pub(crate) mining_jobs: Arc<Mutex<crate::mining::MiningJobStore>>,
    clock_override_unix: Option<Arc<AtomicU64>>,
    actor_thread: Arc<Mutex<Option<thread::JoinHandle<()>>>>,
    boot_id: String,
    event_log: Arc<Mutex<NodeEventLog>>,
}

pub struct RunningNode {
    pub handle: NodeHandle,
}

impl RunningNode {
    pub async fn start(cfg: NodeConfig) -> Result<Self, NodeError> {
        std::fs::create_dir_all(&cfg.data_dir).map_err(|e| StorageError::IoOrDb(e.to_string()))?;
        let lock_path = cfg.data_dir.join("node.lock");
        let lock_file = std::fs::OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(&lock_path)
            .map_err(|e| StorageError::IoOrDb(format!("failed to open node.lock: {e}")))?;
        if let Err(err) = lock_file.try_lock() {
            return Err(NodeError::Storage(StorageError::IoOrDb(format!(
                "data directory is already locked by another node process: {err}"
            ))));
        }
        let db_path = cfg.data_dir.join("chain.db");
        let spool_dir = cfg.data_dir.join("spool");
        let manifest = ChainManifest::active_network();

        // K03 crash recovery: restore previous DB if interrupted during atomic deep-reorg swap.
        let pre_reorg_path = db_path.with_extension("db.pre-reorg");
        if !db_path.exists() && pre_reorg_path.exists() {
            let _ = std::fs::rename(&pre_reorg_path, &db_path);
        } else if db_path.exists() && pre_reorg_path.exists() {
            let _ = std::fs::remove_file(&pre_reorg_path);
        }

        let store = SqliteChainStore::open_pilot(&db_path, cfg.profile, cfg.owner_index_enabled)?;
        let (work_tx, work_updates) = watch::channel(0u64);
        let (hello_tx, hello_rx) = watch::channel(HelloMsg {
            protocol_version: P2P_PROTOCOL_VERSION,
            chain_id: manifest.chain_id,
            genesis_id: manifest.genesis_id,
            services: SERVICE_TX_RELAY
                | if cfg.archive_enabled {
                    SERVICE_ARCHIVE
                } else {
                    SERVICE_PRUNED
                },
            tip_id: store.tip().block_id,
            tip_height: store.tip().height,
            tip_work: store.tip().work,
            pruned_below_height: store.pruned_below_height(),
            nonce: 0,
            unix_time_advisory: 0,
        });
        let spool = BlockSpool::open(&spool_dir, cfg.spool_max_bytes)?;
        let scheduler = PowScheduler::spawn(cfg.pow_config.clone())
            .map_err(|e| NodeError::Sync(SyncError::Pow(e)))?;
        let identity_path = cfg.data_dir.join("peer-identity-v2.json");
        let identity = NodeIdentity::load_or_enroll(&identity_path).map_err(|e| {
            NodeError::Network(format!(
                "identity load/enroll failed ({}): {e}",
                identity_path.display()
            ))
        })?;

        let listener = TcpListener::bind(cfg.listen_addr)
            .await
            .map_err(|e| NodeError::Network(format!("listen bind failed: {e}")))?;
        let listen_addr = listener
            .local_addr()
            .map_err(|e| NodeError::Network(format!("local_addr failed: {e}")))?;

        let registry = PeerRegistry::new(
            identity.peer_id(),
            manifest.chain_id,
            manifest.genesis_id,
            cfg.peer_limits,
        );
        let net = Arc::new(NetShared {
            identity,
            registry: Mutex::new(registry),
            peers: Mutex::new(HashMap::new()),
            in_flight_blocks: Mutex::new(HashMap::new()),
            in_flight_headers: Mutex::new(HashMap::new()),
            req_seq: AtomicU64::new(0),
            shutdown: AtomicBool::new(false),
            shutdown_notify: Notify::new(),
        });

        let (actor_tx, actor_rx) = mpsc::channel(ACTOR_QUEUE_CAP);
        let actor_sched = scheduler.clone();
        let actor_profile = cfg.profile;
        let actor_archive = cfg.archive_enabled;
        let actor_prune = cfg.prune_horizon;
        let actor_mp_cfg = cfg.mempool_config.clone();
        let actor_clock = cfg.clock_override_unix.clone();
        let configured_peer_count = cfg.initial_peers.len();
        let boot_id = generate_boot_id();
        let event_log = Arc::new(Mutex::new(NodeEventLog::default()));
        event_log.lock().unwrap_or_else(|e| e.into_inner()).push(
            &boot_id,
            "node_started",
            serde_json::json!({
                "profile": cfg.profile.name(),
                "archive_enabled": cfg.archive_enabled,
                "prune_horizon": cfg.prune_horizon,
                "initial_height": store.tip().height,
                "initial_tip_id": store.tip().block_id.to_hex(),
            }),
        );
        let actor_boot_id = boot_id.clone();
        let actor_event_log = Arc::clone(&event_log);
        let actor_net = Arc::clone(&net);

        let actor_thread = thread::Builder::new()
            .name("upow-store-actor".into())
            .spawn(move || {
                store_actor_loop(
                    actor_rx,
                    store,
                    spool,
                    actor_sched,
                    actor_profile,
                    actor_archive,
                    actor_prune,
                    actor_mp_cfg,
                    actor_clock,
                    hello_tx,
                    work_tx,
                    configured_peer_count,
                    actor_boot_id,
                    actor_event_log,
                    actor_net,
                    lock_file,
                );
            })
            .map_err(|e| NodeError::Network(format!("spawn store actor failed: {e}")))?;

        let handle = NodeHandle {
            actor_tx,
            hello_rx,
            work_updates,
            net: Arc::clone(&net),
            listen_addr,
            profile: cfg.profile,
            archive_enabled: cfg.archive_enabled,
            scheduler,
            mining_jobs: crate::mining::new_mining_job_store(),
            clock_override_unix: cfg.clock_override_unix.clone(),
            actor_thread: Arc::new(Mutex::new(Some(actor_thread))),
            boot_id,
            event_log,
        };

        // Inbound TCP listener task with bounded pre-handshake permit cap (K05)
        let accept_handle = handle.clone();
        let accept_net = Arc::clone(&net);
        let inbound_permits = Arc::new(tokio::sync::Semaphore::new(cfg.peer_limits.max_inbound));
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = accept_net.shutdown_notify.notified() => break,
                    res = listener.accept() => {
                        match res {
                            Ok((stream, addr)) => {
                                let Ok(permit) = inbound_permits.clone().try_acquire_owned() else {
                                    drop(stream);
                                    continue;
                                };
                                let h = accept_handle.clone();
                                tokio::spawn(async move {
                                    let _permit = permit;
                                    let _ = attach_peer(h, stream, addr, true).await;
                                });
                            }
                            Err(_) => {
                                tokio::time::sleep(Duration::from_millis(50)).await;
                            }
                        }
                    }
                }
            }
        });

        // Periodic ping liveness challenge loop (bounded per-peer state + jitter).
        // Matched Pong proves transport responsiveness without requiring new blocks.
        let ping_net = Arc::clone(&net);
        tokio::spawn(async move {
            let mut rr = 0usize;
            loop {
                let jitter_ms = (rand::rngs::OsRng.next_u64() % 4000) as u64;
                tokio::select! {
                    _ = ping_net.shutdown_notify.notified() => break,
                    _ = tokio::time::sleep(PEER_PING_INTERVAL + Duration::from_millis(jitter_ms)) => {
                        let now_i = Instant::now();
                        let timed_out = ping_net
                            .registry
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .timed_out_ping_peers(now_i, PEER_PING_DEADLINE);
                        for bad_pid in timed_out {
                            if let Some(h) = ping_net.peers.lock().unwrap_or_else(|e| e.into_inner()).get(&bad_pid) {
                                h.close.send_replace(true);
                            }
                        }
                        let pids = ping_net.peer_ids();
                        for pid in pids {
                            let tok = rand::rngs::OsRng.next_u64();
                            ping_net
                                .registry
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .issue_ping(pid, tok, now_i);
                            ping_net.send_to(&pid, NetMessage::Ping(tok));
                        }
                        rr = rr.wrapping_add(1);
                    }
                }
            }
        });

        // Periodic header/body sync loop
        let sync_handle = handle.clone();
        let sync_net = Arc::clone(&net);
        let sync_interval = cfg.sync_interval;
        tokio::spawn(async move {
            let mut rr = 0usize;
            loop {
                tokio::select! {
                    _ = sync_net.shutdown_notify.notified() => break,
                    _ = tokio::time::sleep(sync_interval) => {
                        let _ = sync_handle.actor_tx.try_send(ActorCmd::DrainDeferredAndOrphans);
                        let pids = sync_net.peer_ids();
                        if pids.is_empty() {
                            continue;
                        }
                        let pid = pids[rr % pids.len()];
                        rr = rr.wrapping_add(1);
                        if let Ok(locator) = sync_handle.build_locator().await {
                            let req_id = sync_net.next_req_id();
                            sync_net.record_get_headers_req(pid, req_id);
                            if let Some(h) = sync_net.peers.lock().unwrap_or_else(|e| e.into_inner()).get(&pid) {
                                let _ = h.tx.try_send(Envelope {
                                    req_id,
                                    msg: NetMessage::GetHeaders {
                                        locator,
                                        stop_id: Hash384::ZERO,
                                    },
                                });
                            }
                        }
                        match sync_handle.plan_body_sync().await {
                            Ok(BodySyncPlan::NeedBodies {
                                missing_block_ids, ..
                            }) => {
                                let _ = sync_handle.apply_ready_bodies().await;
                                // Deduplicate in-flight GetBlock requests with 6s expiry (O02)
                                let now_i = Instant::now();
                                let to_req: Vec<(PeerId, Hash384)> = {
                                    let mut inflight = sync_net
                                        .in_flight_blocks
                                        .lock()
                                        .unwrap_or_else(|e| e.into_inner());
                                    inflight.retain(|_, (_, sent)| now_i.duration_since(*sent) < Duration::from_secs(6));
                                    let mut chosen = Vec::new();
                                    for (i, bid) in missing_block_ids.into_iter().take(16).enumerate() {
                                        if inflight.contains_key(&bid) {
                                            continue;
                                        }
                                        let target_pid = pids[(rr + i) % pids.len()];
                                        inflight.insert(bid, (target_pid, now_i));
                                        chosen.push((target_pid, bid));
                                        if chosen.len() >= 8 {
                                            break;
                                        }
                                    }
                                    chosen
                                };
                                for (target_pid, bid) in to_req {
                                    sync_net.send_to(&target_pid, NetMessage::GetBlock(bid));
                                }
                            }
                            Ok(BodySyncPlan::DeepReorgNeedsReplay {
                                missing_block_ids, ..
                            }) => {
                                if missing_block_ids.is_empty() {
                                    let _ = sync_handle.apply_ready_bodies().await;
                                } else {
                                    let archive_pids: Vec<PeerId> = sync_net
                                        .registry
                                        .lock()
                                        .unwrap_or_else(|e| e.into_inner())
                                        .observations()
                                        .into_iter()
                                        .filter(|o| (o.services & SERVICE_ARCHIVE) != 0)
                                        .map(|o| o.peer_id)
                                        .collect();
                                    if archive_pids.is_empty() {
                                        sync_handle
                                            .event_log
                                            .lock()
                                            .unwrap_or_else(|e| e.into_inner())
                                            .push(
                                                &sync_handle.boot_id,
                                                "deep_reorg_no_archive_peer",
                                                serde_json::json!({
                                                    "missing_blocks": missing_block_ids.len()
                                                }),
                                            );
                                    } else {
                                        let now_i = Instant::now();
                                        let to_req: Vec<(PeerId, Hash384)> = {
                                            let mut inflight = sync_net
                                                .in_flight_blocks
                                                .lock()
                                                .unwrap_or_else(|e| e.into_inner());
                                            inflight.retain(|_, (_, sent)| now_i.duration_since(*sent) < Duration::from_secs(6));
                                            let mut chosen = Vec::new();
                                            for (i, bid) in missing_block_ids.into_iter().take(16).enumerate() {
                                                if inflight.contains_key(&bid) {
                                                    continue;
                                                }
                                                let target_pid = archive_pids[(rr + i) % archive_pids.len()];
                                                inflight.insert(bid, (target_pid, now_i));
                                                chosen.push((target_pid, bid));
                                                if chosen.len() >= 8 {
                                                    break;
                                                }
                                            }
                                            chosen
                                        };
                                        for (target_pid, bid) in to_req {
                                            sync_net.send_to(&target_pid, NetMessage::GetBlock(bid));
                                        }
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
        });

        // Initial manual peers (rotating failover + bounded exponential backoff + backup rejoin)
        if !cfg.initial_peers.is_empty() {
            let reconnect_handle = handle.clone();
            let reconnect_net = Arc::clone(&net);
            let manual_peers = cfg.initial_peers;
            tokio::spawn(async move {
                let mut next_idx = 0usize;
                for i in 0..manual_peers.len() {
                    let addr = manual_peers[i];
                    let _ = reconnect_handle.dial_peer(addr).await;
                }
                let mut backoff = Duration::from_secs(2);
                let mut last_rejoin_check = Instant::now();
                loop {
                    tokio::select! {
                        _ = reconnect_net.shutdown_notify.notified() => break,
                        _ = tokio::time::sleep(backoff) => {
                            let connected = reconnect_net.connected_peer_addrs();
                            if connected.is_empty() {
                                let mut reconnected = false;
                                let len = manual_peers.len();
                                for step in 0..len {
                                    let idx = (next_idx + step) % len;
                                    let addr = manual_peers[idx];
                                    if reconnect_handle.dial_peer(addr).await.is_ok() {
                                        reconnected = true;
                                        next_idx = (idx + 1) % len;
                                        if len > 1 {
                                            reconnect_handle.record_event(
                                                "peer_failover_dial",
                                                serde_json::json!({
                                                    "peer_index": idx,
                                                    "addr": addr.to_string(),
                                                    "mode": "reconnect_after_drop",
                                                }),
                                            );
                                        }
                                        break;
                                    }
                                }
                                if !reconnected {
                                    next_idx = (next_idx + 1) % len;
                                }
                                backoff = if reconnected {
                                    Duration::from_secs(2)
                                } else {
                                    (backoff * 2).min(Duration::from_secs(15))
                                };
                            } else {
                                backoff = Duration::from_secs(2);
                                if manual_peers.len() > 1
                                    && connected.len() < manual_peers.len()
                                    && last_rejoin_check.elapsed() >= Duration::from_secs(20)
                                {
                                    last_rejoin_check = Instant::now();
                                    for addr in &manual_peers {
                                        if !connected.contains(addr)
                                            && reconnect_handle.dial_peer(*addr).await.is_ok()
                                        {
                                            reconnect_handle.record_event(
                                                "peer_failover_dial",
                                                serde_json::json!({
                                                    "addr": addr.to_string(),
                                                    "mode": "backup_rejoin",
                                                }),
                                            );
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            });
        }

        Ok(Self { handle })
    }
}

impl NodeHandle {
    pub fn p2p_listen_addr(&self) -> SocketAddr {
        self.listen_addr
    }

    pub fn peer_id(&self) -> PeerId {
        self.net.identity.peer_id()
    }

    pub fn profile(&self) -> StorageProfile {
        self.profile
    }

    pub fn archive_enabled(&self) -> bool {
        self.archive_enabled
    }

    pub fn now_unix(&self) -> u64 {
        self.clock_override_unix
            .as_ref()
            .map(|c| c.load(Ordering::Relaxed))
            .unwrap_or_else(unix_now_secs)
    }

    fn send_cmd<'a, T>(
        &'a self,
        make: impl FnOnce(oneshot::Sender<Result<T, NodeError>>) -> ActorCmd + 'a,
    ) -> impl std::future::Future<Output = Result<T, NodeError>> + 'a {
        let tx = self.actor_tx.clone();
        async move {
            let (reply_tx, reply_rx) = oneshot::channel();
            tx.try_send(make(reply_tx))
                .map_err(|_| NodeError::Backpressure("store_actor_queue_full"))?;
            reply_rx.await.map_err(|_| NodeError::Stopped)?
        }
    }

    pub fn boot_id(&self) -> &str {
        &self.boot_id
    }

    pub fn record_event(&self, event_type: &str, payload: serde_json::Value) {
        self.event_log
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(&self.boot_id, event_type, payload);
    }

    pub fn list_events(&self, since_seq: u64, limit: usize) -> Vec<NodeEvent> {
        self.event_log
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .list_since(since_seq, limit)
    }

    pub async fn status(&self) -> Result<NodeStatusView, NodeError> {
        let peer_count = self.net.peer_count();
        let now_i = Instant::now();
        let (
            active_nodes_count,
            best_peer_work_hex,
            last_fresh_contact_unix,
            last_transport_pong_unix,
            last_pong_age_ms,
            last_chain_check_unix,
            last_chain_check_age_ms,
            last_accepted_block_unix,
            responsive_peer_count,
            chain_evidence,
            has_fresh_chain,
            clock_skew_secs,
        ) = {
            let reg = self.net.registry.lock().unwrap_or_else(|e| e.into_inner());
            (
                reg.peer_count(),
                hex::encode(reg.best_peer_work().to_be_bytes_64()),
                reg.last_fresh_contact_unix(),
                reg.last_transport_pong_unix(),
                reg.last_transport_pong_age_ms(now_i),
                reg.last_chain_check_unix(),
                reg.last_chain_check_age_ms(now_i),
                reg.last_accepted_block_unix(),
                reg.responsive_peer_count(now_i, PEER_FRESH_WINDOW),
                reg.best_chain_evidence().as_str().to_string(),
                reg.has_fresh_chain_agreement(now_i, PEER_FRESH_WINDOW),
                reg.max_abs_clock_skew_secs(),
            )
        };
        let mut view = self
            .send_cmd(|reply| ActorCmd::Status { peer_count, reply })
            .await?;
        let candidate_diverged = view
            .candidate_header_tip
            .as_ref()
            .is_some_and(|c| c.id != view.active_tip.id);
        let read_ready = view.ready && !view.poisoned;
        let peer_responsive = responsive_peer_count > 0;
        let skew_bad = clock_skew_secs.is_some_and(|s| s.unsigned_abs() > 300);
        let (stale, stale_reason, recovery_hint, observation_confidence) = if !read_ready {
            (
                true,
                "storage_unhealthy".to_string(),
                "Inspect local database health and restart node if quarantined.".to_string(),
                "degraded".to_string(),
            )
        } else if peer_count == 0 {
            (
                true,
                "no_peers".to_string(),
                "No validator peers connected; serving read-only local snapshot.".to_string(),
                "isolated_local_only".to_string(),
            )
        } else if candidate_diverged {
            (
                true,
                "candidate_diverged".to_string(),
                "Syncing a higher-work candidate branch; wait for convergence.".to_string(),
                "degraded".to_string(),
            )
        } else if !peer_responsive {
            (
                true,
                "peer_unresponsive".to_string(),
                "Connected peer did not answer recent Ping challenge.".to_string(),
                "isolated_local_only".to_string(),
            )
        } else if !has_fresh_chain {
            (
                true,
                "chain_check_stale".to_string(),
                "Peer answers transport Ping but has not confirmed chain agreement recently.".to_string(),
                "transport_only".to_string(),
            )
        } else if skew_bad {
            (
                true,
                "clock_skew_invalid".to_string(),
                "Verify local system UTC clock against peer time advisory.".to_string(),
                "transport_only".to_string(),
            )
        } else {
            (
                false,
                "fresh".to_string(),
                "Healthy peer agreement.".to_string(),
                "verified_peer_agreement".to_string(),
            )
        };
        let tx_ready = read_ready && !candidate_diverged && peer_responsive;
        let work_ready = read_ready && !candidate_diverged && peer_responsive && has_fresh_chain && !skew_bad;
        let archive_coverage = if view.archive_enabled && view.pruned_below_height == 0 {
            "full_archive".to_string()
        } else {
            format!("pruned_below_{}", view.pruned_below_height)
        };
        view.active_nodes_count = active_nodes_count;
        view.active_nodes_scope = "directly_connected_excluding_self".into();
        view.best_peer_work_hex = best_peer_work_hex;
        view.last_fresh_contact_unix = last_fresh_contact_unix;
        view.last_transport_pong_unix = last_transport_pong_unix;
        view.last_chain_check_unix = last_chain_check_unix;
        view.last_accepted_block_unix = last_accepted_block_unix;
        view.responsive_peer_count = responsive_peer_count;
        view.chain_agreement_evidence = chain_evidence.clone();
        view.health = HealthContractV1 {
            schema: HEALTH_SCHEMA_V1.into(),
            read_ready,
            tx_ready,
            work_ready,
            stale,
            stale_reason,
            recovery_hint,
            observation_confidence,
            local_storage_health: view.storage_health.clone(),
            candidate_diverged,
            archive_coverage,
            clock_skew_secs,
            transport_liveness: TransportLivenessView {
                connected_peers: peer_count,
                responsive_peers: responsive_peer_count,
                last_pong_unix: last_transport_pong_unix,
                last_pong_age_ms,
                last_chain_check_unix,
                last_chain_check_age_ms,
                last_accepted_block_unix,
                chain_evidence,
            },
            build_version: env!("CARGO_PKG_VERSION").into(),
        };
        Ok(view)
    }

    pub async fn chain_tip(&self) -> Result<ChainTipView, NodeError> {
        self.send_cmd(|reply| ActorCmd::ChainTip { reply }).await
    }

    pub async fn get_header(&self, lookup: HeaderLookup) -> Result<Option<HeaderView>, NodeError> {
        self.send_cmd(|reply| ActorCmd::GetHeader { lookup, reply })
            .await
    }

    pub async fn get_block_meta(&self, bid: Hash384) -> Result<BlockMetaView, NodeError> {
        self.send_cmd(|reply| ActorCmd::GetBlockMeta { bid, reply })
            .await
    }

    pub async fn get_block_raw(&self, bid: Hash384) -> Result<Vec<u8>, NodeError> {
        self.send_cmd(|reply| ActorCmd::GetBlockRaw { bid, reply })
            .await
    }

    pub async fn get_utxo(&self, op: OutPoint) -> Result<Option<UtxoView>, NodeError> {
        self.send_cmd(|reply| ActorCmd::GetUtxo { op, reply }).await
    }

    pub async fn get_tx_status(
        &self,
        txid: Hash384,
        hint_block_id: Option<Hash384>,
        hint_height: Option<u64>,
        since_height: Option<u64>,
    ) -> Result<TxStatusView, NodeError> {
        self.send_cmd(|reply| ActorCmd::GetTxStatus {
            txid,
            hint_block_id,
            hint_height,
            since_height,
            reply,
        })
        .await
    }

    pub async fn list_owner_utxos(
        &self,
        owner: Hash384,
        limit: usize,
        cursor: Option<String>,
    ) -> Result<OwnerUtxoPageView, NodeError> {
        self.list_owner_utxos_with_mempool(owner, limit, cursor, false)
            .await
    }

    pub async fn list_owner_utxos_with_mempool(
        &self,
        owner: Hash384,
        limit: usize,
        cursor: Option<String>,
        include_mempool: bool,
    ) -> Result<OwnerUtxoPageView, NodeError> {
        self.send_cmd(|reply| ActorCmd::ListOwnerUtxos {
            owner,
            limit,
            cursor,
            include_mempool,
            reply,
        })
        .await
    }

    pub async fn list_owner_activity(
        &self,
        owner: Hash384,
        direction: String,
        offset: usize,
        limit: usize,
    ) -> Result<OwnerActivityPageView, NodeError> {
        self.send_cmd(|reply| ActorCmd::ListOwnerActivity {
            owner,
            direction,
            offset,
            limit,
            reply,
        })
        .await
    }

    pub async fn list_recent_blocks(
        &self,
        before_height: Option<u64>,
        limit: usize,
    ) -> Result<RecentBlocksPageView, NodeError> {
        self.send_cmd(|reply| ActorCmd::ListRecentBlocks {
            before_height,
            limit,
            reply,
        })
        .await
    }

    pub async fn get_block_detail(
        &self,
        lookup: HeaderLookup,
        offset: usize,
        limit: usize,
    ) -> Result<BlockDetailView, NodeError> {
        self.send_cmd(|reply| ActorCmd::GetBlockDetail {
            lookup,
            offset,
            limit,
            reply,
        })
        .await
    }

    pub async fn list_mempool_txs(
        &self,
        offset: usize,
        limit: usize,
    ) -> Result<MempoolTxsPageView, NodeError> {
        self.send_cmd(|reply| ActorCmd::ListMempoolTxs {
            offset,
            limit,
            reply,
        })
        .await
    }

    pub async fn mempool_status(&self) -> Result<MempoolStatus, NodeError> {
        self.send_cmd(|reply| ActorCmd::MempoolStatus { reply })
            .await
    }

    pub async fn mempool_fee_tiers(
        &self,
        framed_bytes: usize,
    ) -> Result<upow_mempool::FeeTierEstimate, NodeError> {
        self.send_cmd(|reply| ActorCmd::MempoolFeeTiers {
            framed_bytes,
            reply,
        })
        .await
    }

    pub async fn submit_raw_tx(
        &self,
        raw: Vec<u8>,
        source_peer: Option<PeerId>,
    ) -> Result<AdmitReceipt, NodeError> {
        let (receipt, canon_raw) = self
            .send_cmd(|reply| ActorCmd::SubmitRawTx {
                raw,
                source_peer,
                reply,
            })
            .await?;
        let tid_b: [u8; 48] = hex::decode(&receipt.txid)
            .ok()
            .and_then(|v| v.try_into().ok())
            .unwrap_or([0u8; 48]);
        self.net.broadcast_except(
            source_peer,
            NetMessage::Tx {
                txid: Hash384(tid_b),
                raw_tx_framed: canon_raw,
            },
        );
        Ok(receipt)
    }

    pub async fn storage_status(&self) -> Result<StorageStatusView, NodeError> {
        self.send_cmd(|reply| ActorCmd::StorageStatus { reply })
            .await
    }

    pub async fn build_hello(&self, nonce: u64) -> Result<HelloMsg, NodeError> {
        if self.actor_tx.is_closed() {
            return Err(NodeError::Stopped);
        }
        let mut hello = self.hello_rx.borrow().clone();
        hello.nonce = nonce;
        hello.unix_time_advisory = self.now_unix();
        Ok(hello)
    }

    pub async fn handle_get_headers(
        &self,
        locator: Vec<Hash384>,
        stop_id: Hash384,
    ) -> Result<NetMessage, NodeError> {
        self.send_cmd(|reply| ActorCmd::HandleGetHeaders {
            locator,
            stop_id,
            reply,
        })
        .await
    }

    pub async fn handle_get_block(&self, bid: Hash384) -> Result<NetMessage, NodeError> {
        self.send_cmd(|reply| ActorCmd::HandleGetBlock { bid, reply })
            .await
    }

    pub async fn handle_get_tx(&self, ids: Vec<Hash384>) -> Result<Vec<NetMessage>, NodeError> {
        self.send_cmd(|reply| ActorCmd::HandleGetTx { ids, reply })
            .await
    }

    pub async fn admit_headers(
        &self,
        headers: Vec<BlockHeader>,
        source_peer: PeerId,
    ) -> Result<(Vec<Hash384>, bool), NodeError> {
        self.send_cmd(|reply| ActorCmd::AdmitHeaders {
            headers,
            source_peer,
            reply,
        })
        .await
    }

    pub async fn ingest_block(
        &self,
        bid: Hash384,
        raw_block: Vec<u8>,
    ) -> Result<Option<BlockHeader>, NodeError> {
        self.send_cmd(|reply| ActorCmd::IngestBlock {
            block: Some((bid, raw_block)),
            reply,
        })
        .await
    }

    async fn apply_ready_bodies(&self) -> Result<Option<BlockHeader>, NodeError> {
        self.send_cmd(|reply| ActorCmd::IngestBlock { block: None, reply })
            .await
    }

    pub async fn build_locator(&self) -> Result<Vec<Hash384>, NodeError> {
        self.send_cmd(|reply| ActorCmd::BuildLocator { reply })
            .await
    }

    pub async fn plan_body_sync(&self) -> Result<BodySyncPlan, NodeError> {
        self.send_cmd(|reply| ActorCmd::PlanBodySync { reply })
            .await
    }

    /// Explicit opt-in local pilot mining (NEVER started automatically).
    pub async fn mine_blocks_local(
        &self,
        count: u64,
        miner_owner: Hash384,
        base_timestamp: Option<u64>,
    ) -> Result<Vec<Hash384>, NodeError> {
        let (ids, headers) = self
            .send_cmd(|reply| ActorCmd::MineBlocksLocal {
                count,
                miner_owner,
                base_timestamp,
                reply,
            })
            .await?;
        for chunk in headers.chunks(MAX_HEADERS_PER_MSG) {
            self.net
                .broadcast_except(None, NetMessage::Headers(chunk.to_vec()));
        }
        Ok(ids)
    }

    pub async fn prune_now(&self, keep_recent: u64) -> Result<u64, NodeError> {
        self.send_cmd(|reply| ActorCmd::PruneNow { keep_recent, reply })
            .await
    }

    pub fn subscribe_mining_epoch(&self) -> tokio::sync::watch::Receiver<u64> {
        self.scheduler.subscribe_mining_epoch()
    }

    pub fn current_mining_epoch(&self) -> u64 {
        self.scheduler.current_mining_epoch()
    }

    pub fn bump_mining_epoch(&self) -> u64 {
        self.scheduler.bump_mining_epoch()
    }

    pub(crate) async fn build_mining_template_with_payouts_cmd(
        &self,
        payouts: std::collections::BTreeMap<Hash384, upow_primitives::U512>,
    ) -> Result<(Block, upow_primitives::Target256, usize, u64), NodeError> {
        self.send_cmd(|reply| ActorCmd::BuildMiningTemplateWithPayouts { payouts, reply })
            .await
    }

    pub async fn commit_mined_block_direct(
        &self,
        block: Block,
        expected_epoch: u64,
        expires_at_unix: u64,
    ) -> Result<bool, NodeError> {
        let hdr = block.header;
        let committed = self
            .commit_mined_block_cmd(block, expected_epoch, expires_at_unix)
            .await?;
        if committed {
            self.broadcast_header(hdr);
        }
        Ok(committed)
    }

    pub(crate) async fn build_mining_template_cmd(
        &self,
        payout_owner: Hash384,
    ) -> Result<(Block, upow_primitives::Target256, usize, u64), NodeError> {
        self.send_cmd(|reply| ActorCmd::BuildMiningTemplate {
            payout_owner,
            reply,
        })
        .await
    }

    pub(crate) async fn commit_mined_block_cmd(
        &self,
        block: Block,
        expected_epoch: u64,
        expires_at_unix: u64,
    ) -> Result<bool, NodeError> {
        self.send_cmd(|reply| ActorCmd::CommitMinedBlock {
            block,
            expected_epoch,
            expires_at_unix,
            reply,
        })
        .await
    }

    pub(crate) fn broadcast_header(&self, hdr: BlockHeader) {
        self.net
            .broadcast_except(None, NetMessage::Headers(vec![hdr]));
    }

    pub async fn compute_fingerprint(&self) -> Result<Hash384, NodeError> {
        self.send_cmd(|reply| ActorCmd::ComputeFingerprint { reply })
            .await
    }

    pub async fn network_hashrate(&self) -> Result<NetworkHashrateView, NodeError> {
        self.send_cmd(|reply| ActorCmd::NetworkHashrate { reply })
            .await
    }

    /// Returns after the Noise handshake and Hello admission, before sync completes.
    pub fn connected_to(&self, addr: SocketAddr) -> bool {
        self.net.connected_peer_addrs().contains(&addr)
    }

    pub async fn dial_peer(&self, addr: SocketAddr) -> Result<(), NodeError> {
        let stream = tokio::time::timeout(HANDSHAKE_TIMEOUT, TcpStream::connect(addr))
            .await
            .map_err(|_| NodeError::Network(format!("dial {addr} timed out")))?
            .map_err(|e| NodeError::Network(format!("dial {addr} failed: {e}")))?;
        attach_peer(self.clone(), stream, addr, false).await
    }

    pub fn disconnect_all_peers(&self) {
        self.net.disconnect_all();
    }

    pub async fn shutdown(&self) {
        self.net.shutdown.store(true, Ordering::SeqCst);
        self.net.disconnect_all();
        self.net.shutdown_notify.notify_waiters();
        let _ = self.actor_tx.send(ActorCmd::Shutdown).await;
        if let Some(j) = self
            .actor_thread
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            let _ = j.join();
        }
        self.scheduler.shutdown();
    }
}

async fn attach_peer(
    node: NodeHandle,
    stream: TcpStream,
    addr: SocketAddr,
    inbound: bool,
) -> Result<(), NodeError> {
    let active_manifest = ChainManifest::active_network();
    let bind = TransportBindContext::p2p_with_genesis(
        P2P_PROTOCOL_VERSION,
        active_manifest.chain_id,
        active_manifest.genesis_id,
    );
    let mut transport = if inbound {
        PqTlsTransport::accept(stream, &node.net.identity, &bind).await
    } else {
        PqTlsTransport::connect(stream, &node.net.identity, &bind).await
    }
    .map_err(|e| NodeError::Network(e.to_string()))?;
    let session_info = transport.session_info().clone();
    let peer_id = transport.remote_peer_id();
    let nonce = rand::rngs::OsRng.next_u64();
    let our_hello = node.build_hello(nonce).await?;

    transport
        .send_envelope(&Envelope {
            req_id: node.net.next_req_id(),
            msg: NetMessage::Hello(our_hello),
        })
        .await
        .map_err(|e| NodeError::Network(e.to_string()))?;

    let remote_env = transport
        .recv_envelope(SMALL_MSG_TIMEOUT)
        .await
        .map_err(|e| NodeError::Network(e.to_string()))?;
    let NetMessage::Hello(remote_hello) = remote_env.msg else {
        return Err(NodeError::Network("expected Hello".into()));
    };

    let (out_tx, out_rx) = mpsc::channel::<Envelope>(PEER_OUT_QUEUE_CAP);
    let (close, _) = watch::channel(false);
    {
        let mut reg = node.net.registry.lock().unwrap_or_else(|e| e.into_inner());
        let mut peers = node.net.peers.lock().unwrap_or_else(|e| e.into_inner());
        if node.net.shutdown.load(Ordering::SeqCst) {
            return Err(NodeError::Stopped);
        }
        // Fix K05 critical bug: `PeerRegistry::admit_peer` takes `is_outbound` (`!inbound`), NOT `inbound`!
        reg.admit_peer(peer_id, addr.ip(), !inbound, &remote_hello, Instant::now())
            .map_err(|e| NodeError::Network(format!("peer rejected: {e:?}")))?;
        peers.insert(
            peer_id,
            PeerConnHandle {
                addr,
                tx: out_tx.clone(),
                close: close.clone(),
            },
        );
    }

    let peer_count_after = node.net.peer_count();
    node.record_event(
        "peer_connected",
        serde_json::json!({
            "peer_id": hex::encode(&peer_id.0[..8]),
            "inbound": inbound,
            "peer_count": peer_count_after,
            "remote_tip_height": remote_hello.tip_height,
            "transport_profile": session_info.profile_id,
            "kx_group": session_info.key_exchange_group,
            "peer_sig_scheme": session_info.peer_signature_scheme,
        }),
    );

    tokio::spawn(run_peer(
        node, transport, addr, peer_id, out_tx, out_rx, close,
    ));
    Ok(())
}

async fn run_peer(
    node: NodeHandle,
    transport: PqTlsTransport,
    addr: SocketAddr,
    peer_id: PeerId,
    out_tx: mpsc::Sender<Envelope>,
    mut out_rx: mpsc::Receiver<Envelope>,
    close: watch::Sender<bool>,
) {
    // Start sending as soon as the peer is admitted, even if the store is busy.
    let (mut reader, mut writer) = transport.into_split();
    let close_w = close.clone();
    let mut writer_closed = close.subscribe();
    let writer_task = tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = wait_for_peer_close(&mut writer_closed) => break,
                maybe_out = out_rx.recv() => {
                    let Some(env) = maybe_out else { break };
                    if writer.send_envelope(&env).await.is_err() {
                        close_w.send_replace(true);
                        break;
                    }
                }
            }
        }
    });

    // Kick off header sync immediately after handshake.
    let mut closed = close.subscribe();
    let locator = tokio::select! {
        _ = wait_for_peer_close(&mut closed) => None,
        locator = node.build_locator() => locator.ok(),
    };
    if let Some(locator) = locator {
        let req_id = node.net.next_req_id();
        node.net.record_get_headers_req(peer_id, req_id);
        let _ = out_tx.try_send(Envelope {
            req_id,
            msg: NetMessage::GetHeaders {
                locator,
                stop_id: Hash384::ZERO,
            },
        });
    }

    loop {
        tokio::select! {
            _ = wait_for_peer_close(&mut closed) => break,
            res = reader.recv_envelope(IDLE_TIMEOUT) => {
                let Ok(env) = res else { break };
                match env.msg {
                    NetMessage::Ping(tok) => {
                        let _ = out_tx.try_send(Envelope {
                            req_id: env.req_id,
                            msg: NetMessage::Pong(tok),
                        });
                    }
                    NetMessage::Pong(tok) => {
                        let _ = node
                            .net
                            .registry
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .record_pong(peer_id, tok, Instant::now(), unix_now_secs());
                    }
                    NetMessage::Hello(_) => {}
                    NetMessage::GetHeaders { locator, stop_id } => {
                        if let Ok(resp) = node.handle_get_headers(locator, stop_id).await {
                            let _ = out_tx.try_send(Envelope {
                                req_id: env.req_id,
                                msg: resp,
                            });
                        }
                    }
                    NetMessage::Headers(hdrs) => {
                        let matched_req = node.net.take_get_headers_req(peer_id, env.req_id);
                        if hdrs.is_empty() {
                            // Compatible empty Headers ONLY counts as quiet-chain agreement when matched
                            // to our in-flight GetHeaders request ID (never unsolicited empty frames).
                            if matched_req {
                                node.net
                                    .registry
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .record_chain_check_agreement(peer_id, Instant::now(), unix_now_secs(), true);
                            }
                            continue;
                        }
                        if let Ok((new_ids, full_batch)) = node.admit_headers(hdrs, peer_id).await {
                            node.net
                                .registry
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .record_chain_check_agreement(peer_id, Instant::now(), unix_now_secs(), false);
                            if full_batch {
                                if let Ok(loc) = node.build_locator().await {
                                    let req_id = node.net.next_req_id();
                                    node.net.record_get_headers_req(peer_id, req_id);
                                    let _ = out_tx.try_send(Envelope {
                                        req_id,
                                        msg: NetMessage::GetHeaders {
                                            locator: loc,
                                            stop_id: Hash384::ZERO,
                                        },
                                    });
                                }
                            }
                            if !new_ids.is_empty() {
                                match node.plan_body_sync().await {
                                    Ok(BodySyncPlan::NeedBodies { missing_block_ids, .. })
                                    | Ok(BodySyncPlan::DeepReorgNeedsReplay { missing_block_ids, .. }) => {
                                        if missing_block_ids.is_empty() {
                                            let _ = node.apply_ready_bodies().await;
                                        } else {
                                            for bid in missing_block_ids.into_iter().take(4) {
                                                let _ = out_tx.try_send(Envelope {
                                                    req_id: node.net.next_req_id(),
                                                    msg: NetMessage::GetBlock(bid),
                                                });
                                            }
                                        }
                                    }
                                    _ => {}
                                }
                            }
                        }
                    }
                    NetMessage::GetBlock(bid) => {
                        if let Ok(resp) = node.handle_get_block(bid).await {
                            let _ = out_tx.try_send(Envelope {
                                req_id: env.req_id,
                                msg: resp,
                            });
                        }
                    }
                    NetMessage::Block { block_id, raw_block } => {
                        node.net
                            .in_flight_blocks
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .remove(&block_id);
                        // NEVER update fresh peer contact before `ingest_block` validates the block!
                        match node.ingest_block(block_id, raw_block).await {
                            Ok(Some(hdr)) => {
                                node.net
                                    .registry
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .record_validated_block_from_peer(
                                        peer_id,
                                        hdr.height,
                                        upow_primitives::U512::ZERO,
                                        Instant::now(),
                                        unix_now_secs(),
                                    );
                                node.net.broadcast_except(Some(peer_id), NetMessage::Headers(vec![hdr]));
                            }
                            Ok(None) => {}
                            Err(NodeError::Sync(SyncError::Storage(ref se)))
                                if matches!(se, StorageError::BodyMismatch | StorageError::Codec(_)) =>
                            {
                                // Bad wire body: penalize sender modestly; NEVER poison valid header (K01/K05)
                                let banned = node
                                    .net
                                    .registry
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .record_abuse(peer_id, upow_net::AbuseKind::InvalidWire, Instant::now());
                                if banned {
                                    break;
                                }
                            }
                            Err(_) => {}
                        }
                    }
                    NetMessage::InvTx(items) => {
                        let req_ids: Vec<Hash384> = items.into_iter().map(|(tid, _)| tid).collect();
                        if !req_ids.is_empty() {
                            let _ = out_tx.try_send(Envelope {
                                req_id: node.net.next_req_id(),
                                msg: NetMessage::GetTx(req_ids),
                            });
                        }
                    }
                    NetMessage::GetTx(ids) => {
                        if let Ok(msgs) = node.handle_get_tx(ids).await {
                            for m in msgs {
                                let _ = out_tx.try_send(Envelope {
                                    req_id: env.req_id,
                                    msg: m,
                                });
                            }
                        }
                    }
                    NetMessage::Tx { raw_tx_framed, .. } => {
                        let _ = node.submit_raw_tx(raw_tx_framed, Some(peer_id)).await;
                    }
                    NetMessage::NotFound { id, .. } => {
                        node.net
                            .in_flight_blocks
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .remove(&id);
                    }
                    NetMessage::Reject { code, .. } => {
                        let _ = (code, RejectCode::Malformed, NotFoundReason::Unknown);
                    }
                }
            }
        }
    }

    close.send_replace(true);
    writer_task.abort();
    let _ = writer_task.await;

    node.net
        .peers
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&peer_id);
    node.net
        .registry
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .disconnect_peer(peer_id, addr.ip());
    node.record_event(
        "peer_disconnected",
        serde_json::json!({
            "peer_id": hex::encode(&peer_id.0[..8]),
            "peer_count": node.net.peer_count(),
        }),
    );
}

async fn wait_for_peer_close(closed: &mut watch::Receiver<bool>) {
    let _ = closed.wait_for(|closed| *closed).await;
}

fn header_status_str(st: i64) -> &'static str {
    match st {
        1 => "header_verified",
        2 => "active_validated",
        3 => "invalid_consensus",
        _ => "unknown",
    }
}

fn block_contains_txid(raw_block: &[u8], target: &Hash384) -> Result<bool, NodeError> {
    let blk = Block::decode(raw_block).map_err(|e| NodeError::Storage(StorageError::Codec(e)))?;
    for tx in &blk.transactions {
        let body_bytes = tx
            .body
            .encode()
            .map_err(|e| NodeError::Storage(StorageError::Codec(e)))?;
        if tx_id(&body_bytes) == *target {
            return Ok(true);
        }
    }
    Ok(false)
}

fn run_prune_checked(
    st_now: &mut SqliteChainStore,
    keep: u64,
    last_prune_error: &mut Option<String>,
    prune_error_count: &mut u64,
    boot_id: &str,
    event_log: &Arc<Mutex<NodeEventLog>>,
) -> Result<u64, NodeError> {
    match st_now.prune_history(keep) {
        Ok(ps) => {
            *last_prune_error = None;
            event_log.lock().unwrap_or_else(|e| e.into_inner()).push(
                boot_id,
                "prune_result",
                serde_json::json!({
                    "ok": true,
                    "keep_recent": keep,
                    "pruned_blocks": ps.blocks_pruned,
                    "pruned_below_height": ps.pruned_below_height,
                    "prune_error_count": *prune_error_count,
                }),
            );
            Ok(ps.pruned_below_height)
        }
        Err(e) => {
            let msg = e.to_string();
            eprintln!("UPOW_NODE_PRUNE_ERROR keep={keep} err={msg}");
            *prune_error_count = prune_error_count.saturating_add(1);
            *last_prune_error = Some(msg.clone());
            event_log.lock().unwrap_or_else(|e| e.into_inner()).push(
                boot_id,
                "prune_result",
                serde_json::json!({
                    "ok": false,
                    "keep_recent": keep,
                    "error": msg,
                    "prune_error_count": *prune_error_count,
                }),
            );
            Err(NodeError::from(e))
        }
    }
}

fn flush_mempool_events(
    mempool: &Mempool,
    last_seq: &mut u64,
    boot_id: &str,
    event_log: &Arc<Mutex<NodeEventLog>>,
) {
    let evs = mempool.events_since(*last_seq);
    if evs.is_empty() {
        return;
    }
    let mut log = event_log.lock().unwrap_or_else(|e| e.into_inner());
    for ev in evs {
        *last_seq = ev.seq;
        let etype = match ev.event.as_str() {
            "admitted" => "mempool_admit",
            "rejected" => "mempool_reject",
            "evicted" => "mempool_evict",
            "requeued" => "mempool_requeue",
            "confirmed" => "mempool_confirm",
            _ => "mempool_event",
        };
        log.push(
            boot_id,
            etype,
            serde_json::json!({
                "txid": ev.txid,
                "reason": ev.reason,
                "tip_height": ev.tip_height,
                "mempool_unix_ms": ev.unix_ms,
            }),
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn store_actor_loop(
    mut rx: mpsc::Receiver<ActorCmd>,
    store: SqliteChainStore,
    spool: BlockSpool,
    scheduler: PowScheduler,
    profile: StorageProfile,
    archive_enabled: bool,
    prune_horizon: Option<u64>,
    mempool_cfg: MempoolConfig,
    clock_override: Option<Arc<AtomicU64>>,
    hello_tx: watch::Sender<HelloMsg>,
    work_tx: watch::Sender<u64>,
    configured_peer_count: usize,
    boot_id: String,
    event_log: Arc<Mutex<NodeEventLog>>,
    net: Arc<NetShared>,
    _data_dir_lock: std::fs::File,
) {
    let manifest = ChainManifest::active_network();
    let sync = SyncEngine::new(manifest.clone(), archive_enabled);
    let mut mempool = Mempool::new(mempool_cfg, store.tip().block_id, store.tip().height);
    let data_dir = store
        .db_path()
        .parent()
        .map(std::path::Path::to_path_buf)
        .unwrap_or_else(|| std::path::Path::new(".").to_path_buf());
    // Clean up any interrupted deep-reorg staging dirs left from a prior crash (K03)
    if let Ok(entries) = std::fs::read_dir(&data_dir) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if name.starts_with("upow-deep-replay-") && entry.path().is_dir() {
                let _ = std::fs::remove_dir_all(entry.path());
            }
        }
    }
    let mempool_snapshot_path = data_dir.join("mempool.bin");
    let (mp_loaded, mp_dropped) =
        mempool.load_and_revalidate(&mempool_snapshot_path, &store, Instant::now());
    if mp_loaded > 0 || mp_dropped > 0 {
        event_log.lock().unwrap_or_else(|e| e.into_inner()).push(
            &boot_id,
            "mempool_restored",
            serde_json::json!({ "admitted": mp_loaded, "rejected": mp_dropped }),
        );
    }
    let mut last_mp_event_seq: u64 = 0;
    let mut last_wal_checkpoint = Instant::now();
    let mut last_mempool_save = Instant::now();

    let now_unix = || -> u64 {
        clock_override
            .as_ref()
            .map(|c| c.load(Ordering::Relaxed))
            .unwrap_or_else(unix_now_secs)
    };
    // Hello is advisory and can be sent while the actor waits for PoW or SQLite.
    // Publish the tip and pruning boundary together from the committed store.
    let publish_hello = |store: &SqliteChainStore| {
        hello_tx.send_modify(|hello| {
            hello.tip_id = store.tip().block_id;
            hello.tip_height = store.tip().height;
            hello.tip_work = store.tip().work;
            hello.pruned_below_height = store.pruned_below_height();
        });
    };
    let mut store_slot = Some(store);
    let mut spool_slot = Some(spool);
    let mut sync_slot = Some(sync);
    let mut last_prune_error: Option<String> = None;
    let mut prune_error_count: u64 = 0;

    while let Some(cmd) = rx.blocking_recv() {
        let store = store_slot.as_mut().expect("store_slot always populated");
        let spool = spool_slot.as_ref().expect("spool_slot always populated");
        let sync = sync_slot.as_mut().expect("sync_slot always populated");
        match cmd {
            ActorCmd::Shutdown => {
                if let Err(e) = mempool.save_snapshot(&mempool_snapshot_path) {
                    event_log.lock().unwrap_or_else(|e| e.into_inner()).push(
                        &boot_id,
                        "storage_warning",
                        serde_json::json!({
                            "component": "mempool_snapshot",
                            "phase": "shutdown",
                            "error": e.to_string(),
                        }),
                    );
                }
                let _ = store.checkpoint_wal();
                break;
            }
            ActorCmd::DrainDeferredAndOrphans => {
                let ts_now = now_unix();
                let mut to_admit = sync.deferred_future.drain_ready(ts_now);
                while let Some(item) = sync.released_orphan_headers.pop_front() {
                    to_admit.push(item);
                    if to_admit.len() >= 64 {
                        break;
                    }
                }
                for (hdr, peer) in to_admit {
                    let _ = sync.admit_header(
                        store,
                        &scheduler,
                        hdr,
                        peer,
                        ts_now,
                        PowPriority::SyncActive,
                    );
                }
                if last_wal_checkpoint.elapsed() >= Duration::from_secs(120) {
                    let _ = store.checkpoint_wal();
                    last_wal_checkpoint = Instant::now();
                }
                if last_mempool_save.elapsed() >= Duration::from_secs(60) {
                    if let Err(e) = mempool.save_snapshot(&mempool_snapshot_path) {
                        event_log.lock().unwrap_or_else(|e| e.into_inner()).push(
                            &boot_id,
                            "storage_warning",
                            serde_json::json!({
                                "component": "mempool_snapshot",
                                "phase": "periodic",
                                "error": e.to_string(),
                            }),
                        );
                    }
                    last_mempool_save = Instant::now();
                }
            }
            ActorCmd::NetworkHashrate { reply } => {
                let now_u = now_unix();
                let tip = store.tip().clone();
                let target_s = upow_primitives::TARGET_BLOCK_SPACING_SECS.max(1) as u64;
                let window_secs = 7200u64; // 2-hour rolling wall-clock window
                let since_u = now_u.saturating_sub(window_secs);
                let tip_age = now_u.saturating_sub(tip.timestamp);
                let live_rows = store
                    .list_live_observed_blocks_since(since_u, 1024)
                    .unwrap_or_default();
                let header_rows = store.list_recent_header_work(120).unwrap_or_default();
                let last_obs = live_rows.last().map(|r| r.1);

                // Historical header-based sample (always clearly labeled with its height window)
                let (last_active_sample_hps, last_active_sample_window, actual_avg_block_secs) =
                    if header_rows.len() >= 2 {
                        let first = &header_rows[0];
                        let last = &header_rows[header_rows.len() - 1];
                        let dt = last.1.saturating_sub(first.1);
                        let sum_w: f64 = header_rows
                            .iter()
                            .skip(1)
                            .map(|r| {
                                let b = r.2.to_be_bytes_64();
                                u128::from_be_bytes(b[48..64].try_into().unwrap_or([0u8; 16])) as f64
                            })
                            .sum();
                        let blocks = (header_rows.len() - 1) as f64;
                        let hps = if dt >= 10 { Some(sum_w / (dt as f64)) } else { None };
                        let avg = if dt > 0 { Some((dt as f64) / blocks) } else { None };
                        (hps, Some(format!("{}–{}", first.0, last.0)), avg)
                    } else {
                        (None, None, None)
                    };

                let stale_threshold = target_s.saturating_mul(6); // 12 minutes at 120s target
                let (display_state, estimated_hps, observed_window_work_per_sec, confidence) =
                    if tip.height == 0 {
                        ("no_recent_blocks".into(), None, None, "none".into())
                    } else if live_rows.len() >= 3 {
                        let first_obs = live_rows[0].1;
                        let last_obs_t = live_rows[live_rows.len() - 1].1;
                        // Decay naturally using max(observed_span, now - first_obs) so silent gaps decay!
                        let span_s = now_u.saturating_sub(first_obs).max(last_obs_t.saturating_sub(first_obs)).max(target_s);
                        let sum_w: f64 = live_rows
                            .iter()
                            .map(|r| {
                                let b = r.3.to_be_bytes_64();
                                u128::from_be_bytes(b[48..64].try_into().unwrap_or([0u8; 16])) as f64
                            })
                            .sum();
                        let obs_wps = sum_w / (span_s as f64);
                        if now_u.saturating_sub(last_obs_t) > stale_threshold {
                            ("no_recent_blocks".into(), None, Some(obs_wps), "low".into())
                        } else {
                            let conf = if live_rows.len() >= 12 { "high" } else { "medium" };
                            ("live".into(), Some(obs_wps), Some(obs_wps), conf.into())
                        }
                    } else if tip_age > stale_threshold {
                        ("no_recent_blocks".into(), None, None, "none".into())
                    } else {
                        ("estimating".into(), last_active_sample_hps, None, "low".into())
                    };

                let storage_health = if store.is_poisoned() {
                    "poisoned"
                } else {
                    "healthy"
                };
                let _ = reply.send(Ok(NetworkHashrateView {
                    display_state,
                    estimated_hps,
                    observed_window_work_per_sec,
                    last_active_sample_hps,
                    last_active_sample_window,
                    sample_count: live_rows.len(),
                    window_secs,
                    tip_height: tip.height,
                    tip_age_secs: tip_age,
                    last_observed_unix: last_obs,
                    target_block_spacing_secs: target_s,
                    actual_avg_block_secs,
                    confidence,
                    source_health: storage_health.into(),
                    scope_note: "Estimated from locally observed block arrivals in a rolling 2-hour wall-clock window; silence does not prove zero hashing.".into(),
                }));
            }
            ActorCmd::Status { peer_count, reply } => {
                let s = sync.status(store, spool);
                let ready = !store.is_poisoned()
                    && store.validation_origin() != ValidationOrigin::Quarantined;
                let sync_stage = compute_sync_stage(
                    peer_count,
                    s.active_tip.height,
                    &s.active_tip.id,
                    s.candidate_header_tip.as_ref(),
                );
                let storage_health = if store.is_poisoned() {
                    "poisoned".to_string()
                } else if last_prune_error.is_some() {
                    "degraded".to_string()
                } else {
                    "healthy".to_string()
                };
                let stalled = s
                    .candidate_header_tip
                    .as_ref()
                    .is_some_and(|c| c.id != s.active_tip.id)
                    && peer_count == 0;
                let _ = reply.send(Ok(NodeStatusView {
                    network: manifest.network_name.into(),
                    chain_id: manifest.chain_id.to_hex(),
                    genesis_id: manifest.genesis_id.to_hex(),
                    protocol_version: P2P_PROTOCOL_VERSION,
                    node_version: env!("CARGO_PKG_VERSION").into(),
                    resource_profile: profile.name().into(),
                    active_tip: s.active_tip,
                    candidate_header_tip: s.candidate_header_tip,
                    validation_origin: s.validation_origin,
                    ready,
                    archive_enabled: s.archive_enabled,
                    pruned_below_height: s.pruned_below_height,
                    owner_index_enabled: store.owner_index_enabled(),
                    peer_count,
                    configured_peer_count,
                    orphan_count: s.orphan_count,
                    deferred_future_count: s.deferred_future_count,
                    spool_used_bytes: s.spool_used_bytes,
                    spool_max_bytes: s.spool_max_bytes,
                    state_version: s.state_version,
                    storage_revision: s.storage_revision,
                    poisoned: s.poisoned,
                    last_error: s.last_error.or_else(|| last_prune_error.clone()),
                    last_prune_error: last_prune_error.clone(),
                    prune_error_count,
                    boot_id: boot_id.clone(),
                    sync_stage,
                    active_nodes_count: peer_count,
                    active_nodes_scope: "directly_connected_excluding_self".into(),
                    best_peer_work_hex: String::new(),
                    last_fresh_contact_unix: None,
                    last_transport_pong_unix: None,
                    last_chain_check_unix: None,
                    last_accepted_block_unix: None,
                    responsive_peer_count: 0,
                    chain_agreement_evidence: "none".into(),
                    storage_health,
                    stalled,
                    target_block_spacing_secs: upow_primitives::TARGET_BLOCK_SPACING_SECS.max(1) as u64,
                    daa_elapsed_secs: store.tip().daa_clock.elapsed_secs,
                    daa_mtp_secs: store.tip().daa_clock.mtp_secs,
                    health: HealthContractV1::default(),
                }));
            }
            ActorCmd::ChainTip { reply } => {
                let view = ChainTipView {
                    active_tip: TipSummaryJson::from(store.tip()),
                    total_minted_atomic: store.total_minted().to_string(),
                    total_burned_atomic: store.total_burned().to_string(),
                    circulating_atomic: store.circulating().to_string(),
                    state_version: store.state_version(),
                    storage_revision: store.storage_revision(),
                    validation_origin: store.validation_origin().as_str().into(),
                };
                let _ = reply.send(Ok(view));
            }
            ActorCmd::GetHeader { lookup, reply } => {
                let res = (|| -> Result<Option<HeaderView>, NodeError> {
                    let bid = match lookup {
                        HeaderLookup::Height(h) => match store.get_active_block_id_at(h)? {
                            Some(id) => id,
                            None => return Ok(None),
                        },
                        HeaderLookup::BlockId(id) => id,
                    };
                    let Some(info) = store.get_header_info(&bid)? else {
                        return Ok(None);
                    };
                    Ok(Some(HeaderView {
                        block_id: info.block_id.to_hex(),
                        parent_id: info.header.parent_id.to_hex(),
                        height: info.header.height,
                        timestamp: info.header.timestamp,
                        target_hex: hex::encode(info.header.target.0),
                        work_hex: hex::encode(info.per_block_work.to_be_bytes_64()),
                        cum_work_hex: hex::encode(info.cum_work.to_be_bytes_64()),
                        status: header_status_str(info.status).into(),
                        state_version: store.state_version(),
                    }))
                })();
                let _ = reply.send(res);
            }
            ActorCmd::GetBlockMeta { bid, reply } => {
                let res = (|| -> Result<BlockMetaView, NodeError> {
                    if let Some(raw) = store.get_block_bytes(&bid)? {
                        let blk = Block::decode(&raw)
                            .map_err(|e| NodeError::Storage(StorageError::Codec(e)))?;
                        return Ok(BlockMetaView {
                            block_id: bid.to_hex(),
                            parent_id: blk.header.parent_id.to_hex(),
                            height: blk.header.height,
                            timestamp: blk.header.timestamp,
                            tx_count: blk.transactions.len(),
                            raw_bytes: raw.len(),
                            state_version: store.state_version(),
                            status: "retained".into(),
                        });
                    }
                    if store.is_block_pruned(&bid)? {
                        return Err(NodeError::Pruned);
                    }
                    Err(NodeError::NotFound)
                })();
                let _ = reply.send(res);
            }
            ActorCmd::GetBlockRaw { bid, reply } => {
                let res = (|| -> Result<Vec<u8>, NodeError> {
                    if let Some(raw) = store.get_block_bytes(&bid)? {
                        return Ok(raw);
                    }
                    if store.is_block_pruned(&bid)? {
                        return Err(NodeError::Pruned);
                    }
                    Err(NodeError::NotFound)
                })();
                let _ = reply.send(res);
            }
            ActorCmd::GetUtxo { op, reply } => {
                let res = store
                    .get_utxo_point(&op)
                    .map_err(NodeError::from)
                    .map(|opt| {
                        opt.map(|rec| UtxoView {
                            txid: op.txid.to_hex(),
                            vout: op.output_index,
                            amount_atomic: rec.amount.to_string(),
                            owner: rec.owner.to_hex(),
                            created_height: rec.created_height,
                            is_coinbase: rec.is_coinbase,
                            state_version: store.state_version(),
                            tip_id: store.tip().block_id.to_hex(),
                            tip_height: store.tip().height,
                        })
                    });
                let _ = reply.send(res);
            }
            ActorCmd::GetTxStatus {
                txid,
                hint_block_id,
                hint_height,
                since_height,
                reply,
            } => {
                let res = (|| -> Result<TxStatusView, NodeError> {
                    let tip_id = store.tip().block_id;
                    let tip_h = store.tip().height;
                    let state_version = store.state_version();
                    let pruned_below = store.pruned_below_height();
                    let req_since = since_height.unwrap_or(1).max(1);
                    let in_mempool = mempool.contains_txid(&txid);
                    let mp_admitted_ms = mempool.admitted_unix_ms(&txid);
                    let (mp_last_event, mp_last_reason) = match mempool.last_event_for(&txid) {
                        Some(ev) => (Some(ev.event.clone()), Some(ev.reason.clone())),
                        None => (None, None),
                    };
                    let mut hint_on_active: Option<bool> = None;

                    // O(1) disk-backed `tx_index` lookup removes the old 512-block ambiguity (O04/O05)
                    if let Some(entry) = store.lookup_tx_index(&txid)? {
                        let on_active = store.get_active_block_id_at(entry.height)? == Some(entry.block_id);
                        hint_on_active = hint_block_id.map(|hb| hb == entry.block_id && on_active);
                        if on_active {
                            let h_ts = store
                                .get_header_info(&entry.block_id)?
                                .map(|i| i.header.timestamp);
                            let conf = tip_h.saturating_sub(entry.height).saturating_add(1);
                            let bid_hex = entry.block_id.to_hex();
                            return Ok(TxStatusView {
                                txid: txid.to_hex(),
                                status: "confirmed".into(),
                                block_id: Some(bid_hex.clone()),
                                block_height: Some(entry.height),
                                confirmations: conf,
                                in_mempool: false,
                                hint_block_on_active_chain: hint_on_active,
                                tip_id: tip_id.to_hex(),
                                tip_height: tip_h,
                                state_version,
                                pruned_below_height: pruned_below,
                                scanned_from_height: entry.height,
                                scanned_to_height: entry.height,
                                confirmation_depth: conf,
                                first_confirmed_block_height: Some(entry.height),
                                first_confirmed_block_id: Some(bid_hex),
                                first_confirmed_block_time: h_ts,
                                mempool_admitted_unix_ms: mp_admitted_ms,
                                mempool_last_event: mp_last_event,
                                mempool_last_reason: mp_last_reason,
                            });
                        }
                    }

                    // An existing output supplies an inclusion hint even beyond the rolling scan.
                    // A missing output never implies that a transaction was not confirmed.
                    let lookup_id = if hint_block_id.is_some() {
                        hint_block_id
                    } else if let Some(height) = hint_height {
                        store.get_active_block_id_at(height)?
                    } else if let Some(output) = store.get_utxo_point(&OutPoint {
                        txid,
                        output_index: 0,
                    })? {
                        store.get_active_block_id_at(output.created_height)?
                    } else {
                        None
                    };
                    if let Some(hbid) = lookup_id {
                        if let Some(info) = store.get_header_info(&hbid)? {
                            let h = info.header.height;
                            let h_ts = info.header.timestamp;
                            let on_active = store.get_active_block_id_at(h)? == Some(hbid);
                            hint_on_active = hint_block_id.map(|_| on_active);
                            if on_active {
                                if let Some(raw) = store.get_block_bytes(&hbid)? {
                                    if block_contains_txid(&raw, &txid)? {
                                        let conf = tip_h.saturating_sub(h).saturating_add(1);
                                        let bid_hex = hbid.to_hex();
                                        return Ok(TxStatusView {
                                            txid: txid.to_hex(),
                                            status: "confirmed".into(),
                                            block_id: Some(bid_hex.clone()),
                                            block_height: Some(h),
                                            confirmations: conf,
                                            in_mempool: false,
                                            hint_block_on_active_chain: hint_on_active,
                                            tip_id: tip_id.to_hex(),
                                            tip_height: tip_h,
                                            state_version,
                                            pruned_below_height: pruned_below,
                                            scanned_from_height: h,
                                            scanned_to_height: h,
                                            confirmation_depth: conf,
                                            first_confirmed_block_height: Some(h),
                                            first_confirmed_block_id: Some(bid_hex),
                                            first_confirmed_block_time: Some(h_ts),
                                            mempool_admitted_unix_ms: mp_admitted_ms,
                                            mempool_last_event: mp_last_event,
                                            mempool_last_reason: mp_last_reason,
                                        });
                                    }
                                } else if store.is_block_pruned(&hbid)? {
                                    let conf = tip_h.saturating_sub(h).saturating_add(1);
                                    let bid_hex = hbid.to_hex();
                                    return Ok(TxStatusView {
                                        txid: txid.to_hex(),
                                        status: "history_unavailable".into(),
                                        block_id: Some(bid_hex.clone()),
                                        block_height: Some(h),
                                        confirmations: conf,
                                        in_mempool: false,
                                        hint_block_on_active_chain: hint_on_active,
                                        tip_id: tip_id.to_hex(),
                                        tip_height: tip_h,
                                        state_version,
                                        pruned_below_height: pruned_below,
                                        scanned_from_height: h,
                                        scanned_to_height: h,
                                        confirmation_depth: conf,
                                        first_confirmed_block_height: Some(h),
                                        first_confirmed_block_id: Some(bid_hex),
                                        first_confirmed_block_time: Some(h_ts),
                                        mempool_admitted_unix_ms: mp_admitted_ms,
                                        mempool_last_event: mp_last_event,
                                        mempool_last_reason: mp_last_reason,
                                    });
                                }
                            }
                        } else {
                            hint_on_active = hint_block_id.map(|_| false);
                        }
                    }

                    let scan_high = tip_h;
                    let mut scan_low = req_since.max(pruned_below.saturating_add(1)).max(1);
                    if scan_high >= MAX_TX_SCAN_BLOCKS {
                        scan_low = scan_low.max(scan_high.saturating_sub(MAX_TX_SCAN_BLOCKS - 1));
                    }
                    let mut hit_pruned = false;
                    let mut actual_from = 0u64;
                    let mut actual_to = 0u64;

                    if scan_high >= 1 && scan_high >= scan_low {
                        actual_to = scan_high;
                        actual_from = scan_low;
                        let mut h = scan_high;
                        loop {
                            if let Some(bid) = store.get_active_block_id_at(h)? {
                                if let Some(raw) = store.get_block_bytes(&bid)? {
                                    if block_contains_txid(&raw, &txid)? {
                                        let hint_match = hint_block_id.map(|hb| hb == bid);
                                        let conf = tip_h.saturating_sub(h).saturating_add(1);
                                        let bid_hex = bid.to_hex();
                                        let b_ts = store
                                            .get_header_info(&bid)?
                                            .map(|i| i.header.timestamp);
                                        return Ok(TxStatusView {
                                            txid: txid.to_hex(),
                                            status: "confirmed".into(),
                                            block_id: Some(bid_hex.clone()),
                                            block_height: Some(h),
                                            confirmations: conf,
                                            in_mempool: false,
                                            hint_block_on_active_chain: hint_match,
                                            tip_id: tip_id.to_hex(),
                                            tip_height: tip_h,
                                            state_version,
                                            pruned_below_height: pruned_below,
                                            scanned_from_height: h,
                                            scanned_to_height: scan_high,
                                            confirmation_depth: conf,
                                            first_confirmed_block_height: Some(h),
                                            first_confirmed_block_id: Some(bid_hex),
                                            first_confirmed_block_time: b_ts,
                                            mempool_admitted_unix_ms: mp_admitted_ms,
                                            mempool_last_event: mp_last_event,
                                            mempool_last_reason: mp_last_reason,
                                        });
                                    }
                                } else if store.is_block_pruned(&bid)? {
                                    hit_pruned = true;
                                }
                            }
                            if h == scan_low {
                                break;
                            }
                            h -= 1;
                        }
                    }

                    let status = if in_mempool {
                        "pending"
                    } else if hit_pruned
                        || (pruned_below > 0 && req_since <= pruned_below)
                        || (tip_h >= MAX_TX_SCAN_BLOCKS && scan_low > req_since)
                    {
                        "history_unavailable"
                    } else {
                        "unknown"
                    };

                    Ok(TxStatusView {
                        txid: txid.to_hex(),
                        status: status.into(),
                        block_id: None,
                        block_height: None,
                        confirmations: 0,
                        in_mempool,
                        hint_block_on_active_chain: hint_on_active,
                        tip_id: tip_id.to_hex(),
                        tip_height: tip_h,
                        state_version,
                        pruned_below_height: pruned_below,
                        scanned_from_height: actual_from,
                        scanned_to_height: actual_to,
                        confirmation_depth: 0,
                        first_confirmed_block_height: None,
                        first_confirmed_block_id: None,
                        first_confirmed_block_time: None,
                        mempool_admitted_unix_ms: mp_admitted_ms,
                        mempool_last_event: mp_last_event,
                        mempool_last_reason: mp_last_reason,
                    })
                })();
                let _ = reply.send(res);
            }
            ActorCmd::ListOwnerUtxos {
                owner,
                limit,
                cursor,
                include_mempool,
                reply,
            } => {
                let res = (|| -> Result<OwnerUtxoPageView, NodeError> {
                    if !store.owner_index_enabled() {
                        return Err(NodeError::IndexDisabled);
                    }
                    let capped = limit.clamp(1, 256);
                    let after_op = if let Some(cur) = cursor {
                        let parts: Vec<&str> = cur.split(':').collect();
                        if parts.len() != 3 {
                            return Err(NodeError::StaleCursor);
                        }
                        let sv: u64 = parts[0].parse().map_err(|_| NodeError::StaleCursor)?;
                        if sv != store.state_version() {
                            return Err(NodeError::StaleCursor);
                        }
                        let tx_b: [u8; 48] = hex::decode(parts[1])
                            .ok()
                            .and_then(|v| v.try_into().ok())
                            .ok_or(NodeError::StaleCursor)?;
                        let vout: u32 = parts[2].parse().map_err(|_| NodeError::StaleCursor)?;
                        Some(OutPoint {
                            txid: Hash384(tx_b),
                            output_index: vout,
                        })
                    } else {
                        None
                    };
                    let after_key = after_op.map(|op| op.to_db_key());
                    let (rows, sv, tip_id) =
                        store.list_owner_utxos(&owner, after_key.as_ref(), capped + 1)?;
                    let tip_height = store.tip().height;
                    let has_more = rows.len() > capped;
                    let page = &rows[..rows.len().min(capped)];
                    let next_cursor = if has_more {
                        page.last()
                            .map(|(op, _)| format!("{sv}:{}:{}", op.txid.to_hex(), op.output_index))
                    } else {
                        None
                    };
                    let mut items: Vec<OwnerUtxoItem> = if include_mempool {
                        let (spent_by_mp, unconf_outs) =
                            mempool.owner_mempool_delta(&owner, tip_height.saturating_add(1));
                        let mut out: Vec<OwnerUtxoItem> = page
                            .iter()
                            .filter(|(op, _)| !spent_by_mp.contains(op))
                            .map(|(op, rec)| OwnerUtxoItem {
                                txid: op.txid.to_hex(),
                                vout: op.output_index,
                                amount_atomic: rec.amount.to_string(),
                                created_height: rec.created_height,
                                is_coinbase: rec.is_coinbase,
                                unconfirmed: false,
                            })
                            .collect();
                        if next_cursor.is_none() {
                            for (op, rec) in unconf_outs {
                                out.push(OwnerUtxoItem {
                                    txid: op.txid.to_hex(),
                                    vout: op.output_index,
                                    amount_atomic: rec.amount.to_string(),
                                    created_height: rec.created_height,
                                    is_coinbase: false,
                                    unconfirmed: true,
                                });
                            }
                        }
                        out
                    } else {
                        page.iter()
                            .map(|(op, rec)| OwnerUtxoItem {
                                txid: op.txid.to_hex(),
                                vout: op.output_index,
                                amount_atomic: rec.amount.to_string(),
                                created_height: rec.created_height,
                                is_coinbase: rec.is_coinbase,
                                unconfirmed: false,
                            })
                            .collect()
                    };
                    items.shrink_to_fit();
                    Ok(OwnerUtxoPageView {
                        owner: owner.to_hex(),
                        tip_id: tip_id.to_hex(),
                        tip_height,
                        state_version: sv,
                        items,
                        next_cursor,
                    })
                })();
                let _ = reply.send(res);
            }
            ActorCmd::ListOwnerActivity {
                owner,
                direction,
                offset,
                limit,
                reply,
            } => {
                let res = (|| -> Result<OwnerActivityPageView, NodeError> {
                    if !matches!(
                        direction.as_str(),
                        "all" | "incoming" | "outgoing" | "reward"
                    ) {
                        return Err(NodeError::Network("invalid activity direction".into()));
                    }
                    let tip = store.tip();
                    let tip_h = tip.height;
                    let tip_id = tip.block_id;
                    let sv = store.state_version();
                    let pruned_below = store.pruned_below_height();
                    let capped_limit = limit.clamp(1, 100);
                    let need_count = offset.saturating_add(capped_limit).saturating_add(1);
                    let history_complete = pruned_below == 0;
                    let history_from_height = if tip_h == 0 {
                        0
                    } else {
                        pruned_below.saturating_add(1).min(tip_h)
                    };

                    // Indexed Schema v3 owner_history lookup covering v1 and v2 inputs/outputs (O04/O05).
                    // Rows are ordered by `(height DESC, tx_ord DESC, direction ASC)`, so a single tx
                    // with both outgoing (1) and change/incoming (0) rows stays contiguous.
                    let mut matched: Vec<OwnerActivityItem> = Vec::new();
                    let mut cur_key: Option<(u64, u64, Hash384)> = None;
                    let mut cur_in: u128 = 0;
                    let mut cur_out: u128 = 0;

                    let flush_entry = |key: (u64, u64, Hash384),
                                       rec_sum: u128,
                                       spent_sum: u128,
                                       out: &mut Vec<OwnerActivityItem>|
                     -> Result<(), NodeError> {
                        let (h, _ord, tid) = key;
                        let Some(txi) = store.lookup_tx_index(&tid)? else {
                            return Ok(());
                        };
                        let on_active = store.get_active_block_id_at(h)? == Some(txi.block_id);
                        if !on_active {
                            return Ok(());
                        }
                        let kind = if txi.tx_kind == 1 {
                            "reward"
                        } else if spent_sum > 0 {
                            "outgoing"
                        } else {
                            "incoming"
                        };
                        if direction != "all" && direction != kind {
                            return Ok(());
                        }
                        let net_i128 = (rec_sum as i128) - (spent_sum as i128);
                        let timestamp = store
                            .get_header_info(&txi.block_id)?
                            .map(|hi| hi.header.timestamp)
                            .unwrap_or(0);
                        out.push(OwnerActivityItem {
                            txid: tid.to_hex(),
                            kind: kind.to_string(),
                            net_atomic: net_i128.to_string(),
                            received_atomic: rec_sum.min(u128::from(u64::MAX)).to_string(),
                            height: h,
                            block_id: txi.block_id.to_hex(),
                            confirmations: tip_h.saturating_sub(h).saturating_add(1),
                            fee_atomic: txi.fee.to_string(),
                            burn_atomic: txi.burn.to_string(),
                            timestamp,
                        });
                        Ok(())
                    };

                    let mut db_offset = 0usize;
                    let mut exhausted = false;
                    while !exhausted && matched.len() < need_count {
                        let (rows, total_rows, _, _, _) =
                            store.list_owner_history_page(&owner, None, db_offset, 200)?;
                        if rows.is_empty() {
                            break;
                        }
                        db_offset = db_offset.saturating_add(rows.len());
                        if (db_offset as u64) >= total_rows {
                            exhausted = true;
                        }
                        for row in rows {
                            let key = (row.height, row.tx_ord, row.txid);
                            if let Some(prev) = cur_key {
                                if prev != key {
                                    flush_entry(prev, cur_in, cur_out, &mut matched)?;
                                    cur_in = 0;
                                    cur_out = 0;
                                    if matched.len() >= need_count {
                                        cur_key = None;
                                        break;
                                    }
                                }
                            }
                            cur_key = Some(key);
                            if row.direction == 1 {
                                cur_out = cur_out.saturating_add(u128::from(row.amount_atomic));
                            } else {
                                cur_in = cur_in.saturating_add(u128::from(row.amount_atomic));
                            }
                        }
                    }
                    if let Some(last) = cur_key {
                        if matched.len() < need_count {
                            flush_entry(last, cur_in, cur_out, &mut matched)?;
                        }
                    }

                    let has_more = matched.len() > offset.saturating_add(capped_limit);
                    let page = matched
                        .into_iter()
                        .skip(offset)
                        .take(capped_limit)
                        .collect();
                    let next_offset = if has_more {
                        Some((offset.saturating_add(capped_limit)) as u64)
                    } else {
                        None
                    };
                    Ok(OwnerActivityPageView {
                        owner: owner.to_hex(),
                        tip_height: tip_h,
                        tip_id: tip_id.to_hex(),
                        state_version: sv,
                        pruned_below_height: pruned_below,
                        history_from_height,
                        history_complete,
                        next_offset,
                        source: "node_verified".into(),
                        activity: page,
                    })
                })();
                let _ = reply.send(res);
            }
            ActorCmd::ListRecentBlocks {
                before_height,
                limit,
                reply,
            } => {
                let res = (|| -> Result<RecentBlocksPageView, NodeError> {
                    let tip = store.tip();
                    let tip_h = tip.height;
                    let tip_id = tip.block_id;
                    let pruned_below = store.pruned_below_height();
                    let cap = limit.clamp(1, 50);
                    let before_inclusive = before_height.map(|b| b.saturating_sub(1).min(tip_h));
                    let indexed = store.list_block_meta_recent(before_inclusive, cap)?;
                    let mut blocks = Vec::with_capacity(indexed.len());
                    for bm in indexed {
                        let hi_opt = store.get_header_info(&bm.block_id)?;
                        let pruned = bm.height > 0 && bm.height <= pruned_below;
                        blocks.push(RecentBlockSummary {
                            height: bm.height,
                            block_id: bm.block_id.to_hex(),
                            parent_id: hi_opt
                                .as_ref()
                                .map(|i| i.header.parent_id.to_hex())
                                .unwrap_or_default(),
                            timestamp: bm.header_timestamp,
                            cum_work_hex: hex::encode(bm.cum_work.to_be_bytes_64()),
                            target_hex: hi_opt
                                .as_ref()
                                .map(|i| hex::encode(i.header.target.0))
                                .unwrap_or_default(),
                            tx_count: Some(bm.tx_count as usize),
                            raw_bytes: Some(bm.raw_bytes as usize),
                            pruned,
                            miner_owner_hex: bm.miner_owner.map(|o| o.to_hex()),
                            reward_atomic: Some(bm.reward_atomic.to_string()),
                            total_fees_atomic: bm.total_fees.to_string(),
                            total_burn_atomic: bm.total_burn.to_string(),
                        });
                    }
                    Ok(RecentBlocksPageView {
                        tip_height: tip_h,
                        tip_id: tip_id.to_hex(),
                        pruned_below_height: pruned_below,
                        archive_enabled,
                        blocks,
                    })
                })();
                let _ = reply.send(res);
            }
            ActorCmd::GetBlockDetail {
                lookup,
                offset,
                limit,
                reply,
            } => {
                let res = (|| -> Result<BlockDetailView, NodeError> {
                    let tip = store.tip();
                    let tip_h = tip.height;
                    let bid = match lookup {
                        HeaderLookup::Height(h) => store
                            .get_active_block_id_at(h)?
                            .ok_or(NodeError::NotFound)?,
                        HeaderLookup::BlockId(b) => b,
                    };
                    let hi = store
                        .get_header_info(&bid)?
                        .ok_or(NodeError::NotFound)?;
                    let on_active = store.get_active_block_id_at(hi.header.height)? == Some(bid);
                    let confirmations = if on_active {
                        tip_h.saturating_sub(hi.header.height).saturating_add(1)
                    } else {
                        0
                    };
                    let raw_opt = store.get_block_bytes(&bid)?;
                    let pruned = store.is_block_pruned(&bid)?
                        || (raw_opt.is_none() && hi.header.height > 0 && hi.header.height <= store.pruned_below_height());
                    let cap = limit.clamp(1, 50);
                    let rel_diff = hi.header.target.relative_difficulty().map(|(_, s)| s);
                    if let Some(raw) = raw_opt {
                        let raw_len = raw.len();
                        let blk = Block::decode(&raw)
                            .map_err(|e| NodeError::Network(format!("block decode: {e}")))?;
                        let spent_by_ord = store.get_block_spent_by_tx_ord(&bid).ok();
                        let tx_total = blk.transactions.len();
                        // Compute authoritative full-block totals across ALL transactions (never one page!)
                        let mut full_fees = 0u128;
                        let mut full_burned = 0u128;
                        let mut full_burn_ops = 0usize;
                        let mut claimed_subsidy = 0u128;
                        for (i, tx) in blk.transactions.iter().enumerate() {
                            match &tx.body {
                                TxBody::Coinbase(cb) if i == 0 => {
                                    claimed_subsidy = u128::from(cb.claimed_subsidy);
                                }
                                TxBody::Normal(nb) => {
                                    full_fees = full_fees.saturating_add(u128::from(nb.fee));
                                    full_burned = full_burned.saturating_add(u128::from(nb.burn));
                                    if nb.burn > 0 {
                                        full_burn_ops += 1;
                                    }
                                }
                                _ => {}
                            }
                        }
                        let (miner_owner_hex, reward_atomic) = blk
                            .transactions
                            .first()
                            .and_then(|tx| match &tx.body {
                                TxBody::Coinbase(cb) => {
                                    let total: u128 = cb
                                        .outputs
                                        .iter()
                                        .fold(0u128, |acc, o| acc.saturating_add(u128::from(o.amount)));
                                    let owner = match cb.outputs.as_slice() {
                                        [only] => Some(only.owner.to_hex()),
                                        _ => None,
                                    };
                                    Some((owner, Some(total.to_string())))
                                }
                                _ => None,
                            })
                            .unwrap_or((None, None));
                        let net_supply = (claimed_subsidy as i128).saturating_sub(full_burned as i128);
                        let util_pct = format!(
                            "{:.2}",
                            (raw_len as f64) * 100.0 / (upow_primitives::MAX_BLOCK_BYTES as f64)
                        );
                        let mut transactions = Vec::new();
                        for (ord, tx) in blk.transactions.iter().enumerate().skip(offset).take(cap) {
                            let Ok(body_bytes) = tx.body.encode() else {
                                continue;
                            };
                            let tid = tx_id(&body_bytes).to_hex();
                            let ev = upow_primitives::decode_tx_evidence(tx);
                            match &tx.body {
                                TxBody::Coinbase(cb) => {
                                    let outs: Vec<(String, String)> = cb
                                        .outputs
                                        .iter()
                                        .map(|o| (o.owner.to_hex(), o.amount.to_string()))
                                        .collect();
                                    let amt: u128 = cb
                                        .outputs
                                        .iter()
                                        .fold(0u128, |acc, o| acc.saturating_add(u128::from(o.amount)));
                                    transactions.push(BlockDetailTxItem {
                                        txid: tid,
                                        kind: "reward".into(),
                                        sender_owners_hex: Vec::new(),
                                        outputs: outs,
                                        transferred_atomic: amt.to_string(),
                                        fee_atomic: "0".into(),
                                        burn_atomic: "0".into(),
                                        tx_version: ev.tx_version,
                                        witness_kind: ev.witness_kind,
                                        badges: ev.badges,
                                    });
                                }
                                TxBody::Normal(nb) => {
                                    let sender_owners: Vec<String> = spent_by_ord
                                        .as_ref()
                                        .and_then(|m| m.get(&ord))
                                        .map(|inputs| {
                                            let mut s = Vec::new();
                                            for (own, _) in inputs {
                                                let h = own.to_hex();
                                                if !s.contains(&h) {
                                                    s.push(h);
                                                }
                                            }
                                            s
                                        })
                                        .unwrap_or_else(|| {
                                            let mut s = Vec::new();
                                            for g in &tx.witness.groups {
                                                let h = owner_commitment(&g.public_key).to_hex();
                                                if !s.contains(&h) {
                                                    s.push(h);
                                                }
                                            }
                                            s
                                        });
                                    let outputs: Vec<(String, String)> = nb
                                        .outputs
                                        .iter()
                                        .map(|o| (o.owner.to_hex(), o.amount.to_string()))
                                        .collect();
                                    let transferred: u128 = nb
                                        .outputs
                                        .iter()
                                        .filter(|o| !sender_owners.contains(&o.owner.to_hex()))
                                        .map(|o| u128::from(o.amount))
                                        .sum();
                                    let tx_kind = if nb.outputs.is_empty() && nb.burn > 0 {
                                        "burn"
                                    } else {
                                        "transfer"
                                    };
                                    transactions.push(BlockDetailTxItem {
                                        txid: tid,
                                        kind: tx_kind.into(),
                                        sender_owners_hex: sender_owners,
                                        outputs,
                                        transferred_atomic: transferred.to_string(),
                                        fee_atomic: nb.fee.to_string(),
                                        burn_atomic: nb.burn.to_string(),
                                        tx_version: ev.tx_version,
                                        witness_kind: ev.witness_kind,
                                        badges: ev.badges,
                                    });
                                }
                            }
                        }
                        let next_offset = if offset.saturating_add(cap) < tx_total {
                            Some(offset.saturating_add(cap))
                        } else {
                            None
                        };
                        Ok(BlockDetailView {
                            height: hi.header.height,
                            block_id: bid.to_hex(),
                            parent_id: hi.header.parent_id.to_hex(),
                            timestamp: hi.header.timestamp,
                            cum_work_hex: hex::encode(hi.cum_work.to_be_bytes_64()),
                            target_hex: hex::encode(hi.header.target.0),
                            pruned: false,
                            raw_bytes: Some(raw_len),
                            tx_count: Some(tx_total),
                            confirmations,
                            miner_owner_hex,
                            reward_atomic: reward_atomic.clone(),
                            canonical: on_active,
                            totals_scope: "full_block".into(),
                            subsidy_atomic: Some(claimed_subsidy.to_string()),
                            total_fees_atomic: Some(full_fees.to_string()),
                            total_miner_payout_atomic: reward_atomic,
                            total_burned_atomic: Some(full_burned.to_string()),
                            burn_op_count: Some(full_burn_ops),
                            net_supply_change_atomic: Some(net_supply.to_string()),
                            utilization_pct: Some(util_pct),
                            relative_difficulty: rel_diff,
                            transactions,
                            next_offset,
                        })
                    } else if let Some(bm) = store.get_block_meta(&bid)? {
                        let payout = u128::from(bm.reward_atomic);
                        let fees = u128::from(bm.total_fees);
                        let burned = u128::from(bm.total_burn);
                        let subsidy = payout.saturating_sub(fees);
                        let net = (subsidy as i128).saturating_sub(burned as i128);
                        let util_pct = format!(
                            "{:.2}",
                            (bm.raw_bytes as f64) * 100.0 / (upow_primitives::MAX_BLOCK_BYTES as f64)
                        );
                        Ok(BlockDetailView {
                            height: hi.header.height,
                            block_id: bid.to_hex(),
                            parent_id: hi.header.parent_id.to_hex(),
                            timestamp: hi.header.timestamp,
                            cum_work_hex: hex::encode(hi.cum_work.to_be_bytes_64()),
                            target_hex: hex::encode(hi.header.target.0),
                            pruned,
                            raw_bytes: Some(bm.raw_bytes as usize),
                            tx_count: Some(bm.tx_count as usize),
                            confirmations,
                            miner_owner_hex: bm.miner_owner.map(|o| o.to_hex()),
                            reward_atomic: Some(payout.to_string()),
                            canonical: on_active,
                            totals_scope: "indexed_metadata".into(),
                            subsidy_atomic: Some(subsidy.to_string()),
                            total_fees_atomic: Some(fees.to_string()),
                            total_miner_payout_atomic: Some(payout.to_string()),
                            total_burned_atomic: Some(burned.to_string()),
                            burn_op_count: None,
                            net_supply_change_atomic: Some(net.to_string()),
                            utilization_pct: Some(util_pct),
                            relative_difficulty: rel_diff,
                            transactions: Vec::new(),
                            next_offset: None,
                        })
                    } else {
                        Ok(BlockDetailView {
                            height: hi.header.height,
                            block_id: bid.to_hex(),
                            parent_id: hi.header.parent_id.to_hex(),
                            timestamp: hi.header.timestamp,
                            cum_work_hex: hex::encode(hi.cum_work.to_be_bytes_64()),
                            target_hex: hex::encode(hi.header.target.0),
                            pruned,
                            raw_bytes: None,
                            tx_count: None,
                            confirmations,
                            miner_owner_hex: None,
                            reward_atomic: None,
                            canonical: on_active,
                            totals_scope: "body_unavailable".into(),
                            subsidy_atomic: None,
                            total_fees_atomic: None,
                            total_miner_payout_atomic: None,
                            total_burned_atomic: None,
                            burn_op_count: None,
                            net_supply_change_atomic: None,
                            utilization_pct: None,
                            relative_difficulty: rel_diff,
                            transactions: Vec::new(),
                            next_offset: None,
                        })
                    }
                })();
                let _ = reply.send(res);
            }
            ActorCmd::ListMempoolTxs {
                offset,
                limit,
                reply,
            } => {
                let tip = store.tip();
                let ms = mempool.status();
                let cap = limit.clamp(1, 50);
                let items = mempool.list_txs(offset, cap);
                let next_offset = if offset.saturating_add(items.len()) < ms.tx_count {
                    Some(offset.saturating_add(items.len()))
                } else {
                    None
                };
                let _ = reply.send(Ok(MempoolTxsPageView {
                    tip_height: tip.height,
                    tip_id: tip.block_id.to_hex(),
                    tx_count: ms.tx_count,
                    items,
                    next_offset,
                }));
            }
            ActorCmd::MempoolStatus { reply } => {
                let _ = reply.send(Ok(mempool.status()));
            }
            ActorCmd::MempoolFeeTiers {
                framed_bytes,
                reply,
            } => {
                let clamped = framed_bytes.clamp(128, upow_primitives::MAX_TX_FRAME_BYTES);
                let _ = reply.send(Ok(mempool.estimate_fee_tiers(clamped)));
            }
            ActorCmd::SubmitRawTx {
                raw,
                source_peer,
                reply,
            } => {
                if store.validation_origin() == ValidationOrigin::Quarantined || store.is_poisoned()
                {
                    let _ = reply.send(Err(NodeError::NotReady));
                    continue;
                }
                let sp = source_peer.map(|p| p.0);
                let res = mempool
                    .admit_raw_tx(store, &raw, sp, Instant::now())
                    .map(|receipt| {
                        // A better template is available. Old jobs on the same tip stay valid.
                        work_tx.send_modify(|v| *v = v.wrapping_add(1));
                        (receipt, raw)
                    })
                    .map_err(NodeError::from);
                flush_mempool_events(&mempool, &mut last_mp_event_seq, &boot_id, &event_log);
                let _ = reply.send(res);
            }
            ActorCmd::StorageStatus { reply } => {
                let res =
                    store
                        .storage_stats()
                        .map_err(NodeError::from)
                        .map(|st| StorageStatusView {
                            db_role: st.db_role.as_str().into(),
                            validation_origin: st.validation_origin.as_str().into(),
                            active_height: st.active_height,
                            active_tip_id: st.active_tip_id.to_hex(),
                            state_version: st.state_version,
                            storage_revision: st.storage_revision,
                            utxo_count: st.utxo_count,
                            header_count: st.header_count,
                            block_count: st.block_count,
                            pruned_block_count: st.pruned_block_count,
                            undo_count: st.undo_count,
                            pruned_below_height: st.pruned_below_height,
                            owner_index_enabled: st.owner_index_enabled,
                            db_file_bytes: st.db_file_bytes,
                            wal_file_bytes: st.wal_file_bytes,
                            shm_file_bytes: st.shm_file_bytes,
                            spool_bytes: spool.used_bytes(),
                            page_size: st.page_size,
                            page_count: st.page_count,
                            freelist_count: st.freelist_count,
                            allocated_bytes: st.allocated_bytes,
                            reusable_bytes: st.reusable_bytes,
                            canonical_chain_bytes: st.canonical_chain_bytes,
                            archive_storage_bytes: if archive_enabled {
                                Some(st.sqlite_files_bytes.saturating_add(spool.used_bytes()))
                            } else {
                                None
                            },
                            pruned_storage_bytes: if !archive_enabled {
                                Some(st.sqlite_files_bytes.saturating_add(spool.used_bytes()))
                            } else {
                                None
                            },
                            sqlite_files_bytes: Some(st.sqlite_files_bytes),
                            total_storage_bytes: Some(st.sqlite_files_bytes.saturating_add(spool.used_bytes())),
                            spool_bytes_measured: st.spool_bytes_opt,
                            effective_retention_mode: Some(
                                upow_storage::effective_retention_mode(
                                    archive_enabled,
                                    st.pruned_below_height,
                                    st.pruned_block_count,
                                )
                                .to_string(),
                            ),
                            measured_at_unix: now_unix(),
                            last_prune_error: last_prune_error.clone(),
                            prune_error_count,
                        });
                let _ = reply.send(res);
            }
            ActorCmd::HandleGetHeaders {
                locator,
                stop_id,
                reply,
            } => {
                let _ = reply.send(
                    sync.serve_get_headers(store, &locator, stop_id)
                        .map_err(NodeError::from),
                );
            }
            ActorCmd::HandleGetBlock { bid, reply } => {
                let _ = reply.send(sync.serve_get_block(store, &bid).map_err(NodeError::from));
            }
            ActorCmd::HandleGetTx { ids, reply } => {
                let mut out = Vec::new();
                for tid in ids.into_iter().take(64) {
                    if let Some(tx) = mempool.get_tx(&tid) {
                        if let Ok(raw) = tx.encode_framed() {
                            out.push(NetMessage::Tx {
                                txid: tid,
                                raw_tx_framed: raw,
                            });
                        }
                    }
                }
                let _ = reply.send(Ok(out));
            }
            ActorCmd::AdmitHeaders {
                headers,
                source_peer,
                reply,
            } => {
                let full_batch = headers.len() >= MAX_HEADERS_PER_MSG;
                let mut verified_ids = Vec::new();
                let ts_now = now_unix();
                for hdr in headers {
                    match sync.admit_header(
                        store,
                        &scheduler,
                        hdr,
                        Some(source_peer),
                        ts_now,
                        PowPriority::SyncActive,
                    ) {
                        Ok(HeaderAdmitOutcome::Verified { block_id, .. }) => {
                            verified_ids.push(block_id);
                            // Iteratively admit any orphan children unlocked by this verified parent (O02)
                            let mut released_limit = 64usize;
                            while released_limit > 0 {
                                let Some((child_hdr, child_peer)) =
                                    sync.released_orphan_headers.pop_front()
                                else {
                                    break;
                                };
                                released_limit -= 1;
                                if let Ok(HeaderAdmitOutcome::Verified {
                                    block_id: child_id, ..
                                }) = sync.admit_header(
                                    store,
                                    &scheduler,
                                    child_hdr,
                                    child_peer,
                                    ts_now,
                                    PowPriority::SyncActive,
                                ) {
                                    verified_ids.push(child_id);
                                }
                            }
                        }
                        Ok(_) => {}
                        Err(e) => {
                            sync.last_error = Some(e.to_string());
                            break;
                        }
                    }
                }
                let _ = reply.send(Ok((verified_ids, full_batch)));
            }
            ActorCmd::IngestBlock { block, reply } => {
                let ready_plan =
                    (|| -> Result<Option<(BlockHeader, u64, Vec<Hash384>, bool)>, NodeError> {
                        if let Some((bid, raw_block)) = block {
                            if raw_block.len() > MAX_BLOCK_BYTES {
                                return Err(StorageError::Codec(
                                    upow_primitives::CodecError::BlockTooLarge {
                                        len: raw_block.len(),
                                        max: MAX_BLOCK_BYTES,
                                    },
                                )
                                .into());
                            }
                            let Some(info) = store.get_header_info(&bid)? else {
                                return Ok(None);
                            };
                            if info.status == HEADER_STATUS_INVALID_CONSENSUS {
                                return Ok(None);
                            }
                            if !store.has_block_body(&bid)? {
                                spool.put_raw(&bid, &raw_block)?;
                            }
                        }
                        let plan = sync.plan_body_sync(store, spool, MAX_BRANCH_SYNC_DEPTH)?;
                        match plan {
                            BodySyncPlan::NeedBodies {
                                common_ancestor_height,
                                mut branch_block_ids,
                                missing_block_ids,
                                is_reorg,
                                ..
                            } => {
                                if let Some(first_missing) = missing_block_ids.first() {
                                    if is_reorg {
                                        return Ok(None);
                                    }
                                    let available = branch_block_ids
                                        .iter()
                                        .take_while(|id| *id != first_missing)
                                        .count();
                                    branch_block_ids.truncate(available);
                                }
                                if !is_reorg {
                                    branch_block_ids.truncate(8);
                                }
                                let Some(last) = branch_block_ids.last() else {
                                    return Ok(None);
                                };
                                let header = store
                                    .get_header(last)?
                                    .ok_or(StorageError::NotFound("header"))?;
                                Ok(Some((
                                    header,
                                    common_ancestor_height,
                                    branch_block_ids,
                                    false,
                                )))
                            }
                            BodySyncPlan::DeepReorgNeedsReplay {
                                required_height,
                                pruned_below,
                                candidate_tip,
                                full_chain_ids,
                                missing_block_ids,
                            } => {
                                if !missing_block_ids.is_empty() {
                                    event_log.lock().unwrap_or_else(|e| e.into_inner()).push(
                                        &boot_id,
                                        "deep_reorg_waiting_bodies",
                                        serde_json::json!({
                                            "required_height": required_height,
                                            "pruned_below": pruned_below,
                                            "target_tip_id": candidate_tip.block_id.to_hex(),
                                            "target_height": candidate_tip.height,
                                            "missing_blocks": missing_block_ids.len(),
                                        }),
                                    );
                                    return Ok(None);
                                }
                                let Some(last) = full_chain_ids.last() else {
                                    return Ok(None);
                                };
                                let header = store
                                    .get_header(last)?
                                    .ok_or(StorageError::NotFound("header"))?;
                                Ok(Some((header, 0, full_chain_ids, true)))
                            }
                            _ => Ok(None),
                        }
                    })();
                let res = match ready_plan {
                    Ok(None) => Ok(None),
                    Err(e) => Err(e),
                    Ok(Some((hdr, _common_ancestor_height, branch, true))) => {
                        // K03: Atomic deep-reorg replay in isolated staging DB, then safe swap.
                        let st_mv = store_slot.take().unwrap();
                        let sp_mv = spool_slot.take().unwrap();
                        let sy_mv = sync_slot.take().unwrap();
                        let db_path = st_mv.db_path().to_path_buf();
                        let owner_idx = st_mv.owner_index_enabled();
                        let old_tip = st_mv.tip().clone();
                        let target_h = branch.len() as u64;
                        let staging_parent = db_path
                            .parent()
                            .map(std::path::Path::to_path_buf)
                            .unwrap_or_else(|| std::path::Path::new(".").to_path_buf());
                        let sched_clone = scheduler.clone();
                        let wres = scheduler.with_scratch_blocking(move |scratch| {
                            let replay_res = crate::sync::replay_deep_reorg_from_archive(
                                &staging_parent,
                                profile,
                                owner_idx,
                                &old_tip,
                                target_h,
                                |h| {
                                    let idx = (h as usize).saturating_sub(1);
                                    let bid = *branch
                                        .get(idx)
                                        .ok_or_else(|| SyncError::ArchiveReplay("height out of bounds".into()))?;
                                    if let Ok(Some(raw)) = st_mv.get_block_bytes(&bid) {
                                        let blk = Block::decode(&raw)
                                            .map_err(|e| SyncError::Storage(StorageError::Codec(e)))?;
                                        if block_id(&blk.header.encode()) != bid {
                                            return Err(SyncError::ArchiveReplay("store block id mismatch".into()));
                                        }
                                        return Ok(blk);
                                    }
                                    let blk = sp_mv.read_block(&bid)?;
                                    if block_id(&blk.header.encode()) != bid {
                                        return Err(SyncError::ArchiveReplay("spool block id mismatch".into()));
                                    }
                                    Ok(blk)
                                },
                                scratch,
                            );
                            let _ = sched_clone;
                            (st_mv, sp_mv, sy_mv, replay_res)
                        });
                        match wres {
                            Err(e) => {
                                let _ = reply.send(Err(NodeError::Sync(SyncError::Pow(e))));
                                break;
                            }
                            Ok((st_ret, sp_ret, sy_ret, Ok((stage_dir, new_tip, fp)))) => {
                                spool_slot = Some(sp_ret);
                                sync_slot = Some(sy_ret);
                                let old_tip_id = st_ret.tip().block_id;
                                let old_tip_h = st_ret.tip().height;
                                // Close active store cleanly before atomic file swap
                                drop(st_ret);
                                let pre_reorg = db_path.with_extension("db.pre-reorg");
                                let wal = std::path::PathBuf::from(format!("{}-wal", db_path.display()));
                                let shm = std::path::PathBuf::from(format!("{}-shm", db_path.display()));
                                let _ = std::fs::remove_file(&pre_reorg);
                                let staged_db = stage_dir.path().join("chain.db");
                                let swap_res: Result<SqliteChainStore, NodeError> = (|| {
                                    std::fs::rename(&db_path, &pre_reorg)
                                        .map_err(|e| NodeError::Network(format!("deep reorg backup rename: {e}")))?;
                                    let _ = std::fs::remove_file(&wal);
                                    let _ = std::fs::remove_file(&shm);
                                    if let Err(e) = std::fs::rename(&staged_db, &db_path) {
                                        let _ = std::fs::rename(&pre_reorg, &db_path);
                                        return Err(NodeError::Network(format!("deep reorg promote rename: {e}")));
                                    }
                                    match SqliteChainStore::open_pilot(&db_path, profile, owner_idx) {
                                        Ok(s) => {
                                            let _ = std::fs::remove_file(&pre_reorg);
                                            Ok(s)
                                        }
                                        Err(e) => {
                                            let _ = std::fs::remove_file(&db_path);
                                            let _ = std::fs::rename(&pre_reorg, &db_path);
                                            Err(NodeError::from(e))
                                        }
                                    }
                                })();
                                drop(stage_dir);
                                match swap_res {
                                    Ok(reopened) => {
                                        store_slot = Some(reopened);
                                        let st_now = store_slot.as_mut().unwrap();
                                        let _ = mempool.on_new_tip_committed(st_now, &[], Instant::now());
                                        flush_mempool_events(&mempool, &mut last_mp_event_seq, &boot_id, &event_log);
                                        if let Some(keep) = prune_horizon {
                                            let _ = run_prune_checked(
                                                st_now,
                                                keep,
                                                &mut last_prune_error,
                                                &mut prune_error_count,
                                                &boot_id,
                                                &event_log,
                                            );
                                        }
                                        event_log.lock().unwrap_or_else(|e| e.into_inner()).push(
                                            &boot_id,
                                            "deep_reorg_committed",
                                            serde_json::json!({
                                                "old_tip_height": old_tip_h,
                                                "old_tip_id": old_tip_id.to_hex(),
                                                "new_tip_height": new_tip.height,
                                                "new_tip_id": new_tip.block_id.to_hex(),
                                                "state_fingerprint": fp.to_hex(),
                                            }),
                                        );
                                        publish_hello(st_now);
                                        scheduler.bump_mining_epoch();
                                        Ok(Some(hdr))
                                    }
                                    Err(e) => {
                                        // Attempt to reopen original DB so actor remains usable
                                        if let Ok(orig) = SqliteChainStore::open_pilot(&db_path, profile, owner_idx) {
                                            store_slot = Some(orig);
                                            Err(e)
                                        } else {
                                            let _ = reply.send(Err(e));
                                            break;
                                        }
                                    }
                                }
                            }
                            Ok((st_ret, sp_ret, sy_ret, Err(e))) => {
                                store_slot = Some(st_ret);
                                spool_slot = Some(sp_ret);
                                sync_slot = Some(sy_ret);
                                event_log.lock().unwrap_or_else(|e| e.into_inner()).push(
                                    &boot_id,
                                    "deep_reorg_failed",
                                    serde_json::json!({ "error": e.to_string() }),
                                );
                                Err(NodeError::Sync(e))
                            }
                        }
                    }
                    Ok(Some((hdr, common_ancestor_height, branch, false))) => {
                        let mut st_mv = store_slot.take().unwrap();
                        let sp_mv = spool_slot.take().unwrap();
                        let mut sy_mv = sync_slot.take().unwrap();
                        let old_tip_id = st_mv.tip().block_id;
                        let old_tip_h = st_mv.tip().height;
                        let is_reorg_op = common_ancestor_height < old_tip_h;
                        // Capture outgoing active block IDs BEFORE shallow reorg commit (K04)
                        let mut detached_ids = Vec::new();
                        let mut missing_detached = 0usize;
                        if is_reorg_op {
                            for h in (common_ancestor_height + 1)..=old_tip_h {
                                match st_mv.get_active_block_id_at(h) {
                                    Ok(Some(id)) => detached_ids.push(id),
                                    _ => missing_detached += 1,
                                }
                            }
                        }
                        let sched_clone = scheduler.clone();
                        let wres = scheduler.with_scratch_blocking(move |scratch| {
                            let r = sy_mv.apply_spooled_branch(
                                &mut st_mv,
                                &sp_mv,
                                &sched_clone,
                                common_ancestor_height,
                                &branch,
                                scratch,
                            );
                            (st_mv, sp_mv, sy_mv, r)
                        });
                        match wres {
                            Err(e) => {
                                let _ = reply.send(Err(NodeError::Sync(SyncError::Pow(e))));
                                break;
                            }
                            Ok((st_ret, sp_ret, sy_ret, apply_res)) => {
                                store_slot = Some(st_ret);
                                spool_slot = Some(sp_ret);
                                sync_slot = Some(sy_ret);
                                let st_now = store_slot.as_mut().unwrap();
                                let result = match apply_res {
                                    Ok(new_tip) => {
                                        let mut mp_stats = mempool.on_new_tip_committed(
                                            st_now,
                                            &[],
                                            Instant::now(),
                                        );
                                        let mut requeued_txids = Vec::new();
                                        for id in detached_ids {
                                            let block = st_now
                                                .get_block_bytes(&id)
                                                .ok()
                                                .flatten()
                                                .and_then(|raw| Block::decode(&raw).ok())
                                                .filter(|blk| {
                                                    upow_crypto::block_id(&blk.header.encode())
                                                        == id
                                                });
                                            if let Some(blk) = block {
                                                let ids = mempool.requeue_detached(
                                                    st_now,
                                                    &blk.transactions,
                                                    Instant::now(),
                                                    &mut mp_stats,
                                                );
                                                requeued_txids.extend(ids);
                                            } else {
                                                missing_detached += 1;
                                            }
                                        }
                                        if !requeued_txids.is_empty() {
                                            let inv_items: Vec<(Hash384, Hash384)> = requeued_txids
                                                .into_iter()
                                                .take(upow_net::MAX_INV_IDS)
                                                .collect();
                                            let inv_count = inv_items.len();
                                            net.broadcast_except(None, NetMessage::InvTx(inv_items));
                                            event_log
                                                .lock()
                                                .unwrap_or_else(|e| e.into_inner())
                                                .push(
                                                    &boot_id,
                                                    "reorg_requeued_inv",
                                                    serde_json::json!({ "count": inv_count }),
                                                );
                                        }
                                        flush_mempool_events(
                                            &mempool,
                                            &mut last_mp_event_seq,
                                            &boot_id,
                                            &event_log,
                                        );
                                        if is_reorg_op {
                                            event_log
                                                .lock()
                                                .unwrap_or_else(|e| e.into_inner())
                                                .push(
                                                    &boot_id,
                                                    "reorg",
                                                    serde_json::json!({
                                                        "old_tip_height": old_tip_h,
                                                        "old_tip_id": old_tip_id.to_hex(),
                                                        "new_tip_height": new_tip.height,
                                                        "new_tip_id": new_tip.block_id.to_hex(),
                                                        "common_ancestor_height": common_ancestor_height,
                                                        "detached_blocks": old_tip_h.saturating_sub(common_ancestor_height),
                                                        "connected_blocks": new_tip.height.saturating_sub(common_ancestor_height),
                                                        "mempool_removed": mp_stats.removed_confirmed_or_invalid,
                                                        "mempool_requeued": mp_stats.requeued_detached,
                                                        "mempool_dropped": mp_stats.dropped_detached,
                                                        "unavailable_detached_blocks": missing_detached,
                                                    }),
                                                );
                                        }
                                        if let Some(keep) = prune_horizon {
                                            let _ = run_prune_checked(
                                                st_now,
                                                keep,
                                                &mut last_prune_error,
                                                &mut prune_error_count,
                                                &boot_id,
                                                &event_log,
                                            );
                                        }
                                        Ok(Some(hdr))
                                    }
                                    Err(e) => Err(NodeError::Sync(e)),
                                };
                                publish_hello(st_now);
                                result
                            }
                        }
                    }
                };
                let _ = reply.send(res);
            }
            ActorCmd::BuildLocator { reply } => {
                let res = (|| -> Result<Vec<Hash384>, NodeError> {
                    let mut loc = Vec::with_capacity(64);
                    if let Some(best_hdr) = store.best_verified_header_tip()? {
                        if best_hdr.height > store.tip().height {
                            loc.push(best_hdr.block_id);
                        }
                    }
                    let cap = 64usize.saturating_sub(loc.len());
                    for id in store.build_block_locator(cap)? {
                        if loc.last().copied() != Some(id) && !loc.contains(&id) {
                            loc.push(id);
                        }
                    }
                    Ok(loc)
                })();
                let _ = reply.send(res);
            }
            ActorCmd::PlanBodySync { reply } => {
                let plan = sync.plan_body_sync(store, spool, MAX_BRANCH_SYNC_DEPTH);
                if let Err(ref error) = plan {
                    sync.last_error = Some(error.to_string());
                }
                let _ = reply.send(plan.map_err(NodeError::from));
            }
            ActorCmd::MineBlocksLocal {
                count,
                miner_owner,
                base_timestamp,
                reply,
            } => {
                let mut mined_ids = Vec::new();
                let mut mined_hdrs = Vec::new();
                let mut err_opt: Option<NodeError> = None;
                for i in 0..count {
                    let (tpl, exp_target, pow_limit) = {
                        let st_ref = store_slot.as_ref().unwrap();
                        let recent = match st_ref.load_recent_timestamps() {
                            Ok(r) => r,
                            Err(e) => {
                                err_opt = Some(e.into());
                                break;
                            }
                        };
                        let mtp = upow_consensus::median_time_past(&recent)
                            .unwrap_or(st_ref.tip().timestamp);
                        #[cfg(test)]
                        let ts = if let Some(base) = base_timestamp {
                            base.saturating_add(i.saturating_mul(120))
                                .max(mtp.saturating_add(1))
                        } else {
                            now_unix().max(mtp.saturating_add(1))
                        };
                        #[cfg(not(test))]
                        let ts = {
                            let _ = base_timestamp;
                            now_unix().max(mtp.saturating_add(1))
                        };
                        let tpl =
                            mempool.build_mining_template(st_ref, &recent, miner_owner, i + 1, ts);
                        (tpl, st_ref.expected_next_target(), manifest.pow_limit)
                    };
                    // Mine AND commit on the single global 128 MiB scratch!
                    let mut st_mv = store_slot.take().unwrap();
                    let out_res = scheduler.with_scratch_blocking(move |scratch| {
                        let mut blk = tpl;
                        loop {
                            match evaluate_consensus_header_pow(
                                &blk.header,
                                &exp_target,
                                &pow_limit,
                                scratch,
                            ) {
                                Ok(ev) if ev.accepted => break,
                                Ok(_) => blk.header.nonce = blk.header.nonce.wrapping_add(1),
                                Err(e) => {
                                    return (
                                        st_mv,
                                        Err(NodeError::Sync(SyncError::Pow(
                                            crate::pow_scheduler::PowScheduleError::InvalidPow(e),
                                        ))),
                                    );
                                }
                            }
                        }
                        let bid = block_id(&blk.header.encode());
                        let hdr = blk.header;
                        let r = st_mv
                            .apply_block(&blk, scratch)
                            .map(|_| (bid, hdr))
                            .map_err(NodeError::from);
                        (st_mv, r)
                    });
                    match out_res {
                        Ok((st_ret, Ok((bid, hdr)))) => {
                            store_slot = Some(st_ret);
                            let st_now = store_slot.as_mut().unwrap();
                            let _ = mempool.on_new_tip_committed(st_now, &[], Instant::now());
                            flush_mempool_events(
                                &mempool,
                                &mut last_mp_event_seq,
                                &boot_id,
                                &event_log,
                            );
                            if let Some(keep) = prune_horizon {
                                let _ = run_prune_checked(
                                    st_now,
                                    keep,
                                    &mut last_prune_error,
                                    &mut prune_error_count,
                                    &boot_id,
                                    &event_log,
                                );
                            }
                            publish_hello(st_now);
                            scheduler.bump_mining_epoch();
                            mined_ids.push(bid);
                            mined_hdrs.push(hdr);
                        }
                        Ok((st_ret, Err(e))) => {
                            store_slot = Some(st_ret);
                            err_opt = Some(e);
                            break;
                        }
                        Err(e) => {
                            let _ = reply.send(Err(NodeError::Sync(SyncError::Pow(e))));
                            // Store was moved into closure and dropped on WorkerStopped; exit cleanly.
                            return;
                        }
                    }
                }
                if let Some(e) = err_opt {
                    let _ = reply.send(Err(e));
                } else {
                    let _ = reply.send(Ok((mined_ids, mined_hdrs)));
                }
            }
            ActorCmd::BuildMiningTemplateWithPayouts { payouts, reply } => {
                let res =
                    (|| -> Result<(Block, upow_primitives::Target256, usize, u64), NodeError> {
                        if store.is_poisoned()
                            || store.validation_origin() == ValidationOrigin::Quarantined
                        {
                            return Err(NodeError::NotReady);
                        }
                        let recent = store.load_recent_timestamps()?;
                        let mtp = upow_consensus::median_time_past(&recent)
                            .unwrap_or(store.tip().timestamp);
                        let ts = now_unix().max(mtp.saturating_add(1));
                        let extra_nonce = rand::rngs::OsRng.next_u64();
                        let tpl = mempool.build_pool_template(
                            store, &recent, payouts.len(), extra_nonce, ts,
                            |reward| crate::p2pool::allocate(reward, &payouts),
                        ).ok_or(NodeError::NotReady)?;
                        let exp_target = store.expected_next_target();
                        let tx_count = tpl.transactions.len();
                        let fees: u64 = tpl
                            .transactions
                            .iter()
                            .skip(1)
                            .filter_map(|t| match &t.body {
                                upow_primitives::TxBody::Normal(nb) => Some(nb.fee),
                                _ => None,
                            })
                            .sum();
                        Ok((tpl, exp_target, tx_count, fees))
                    })();
                let _ = reply.send(res);
            }
            ActorCmd::BuildMiningTemplate {
                payout_owner,
                reply,
            } => {
                let res =
                    (|| -> Result<(Block, upow_primitives::Target256, usize, u64), NodeError> {
                        if store.is_poisoned()
                            || store.validation_origin() == ValidationOrigin::Quarantined
                        {
                            return Err(NodeError::NotReady);
                        }
                        let recent = store.load_recent_timestamps()?;
                        let mtp = upow_consensus::median_time_past(&recent)
                            .unwrap_or(store.tip().timestamp);
                        let ts = now_unix().max(mtp.saturating_add(1));
                        let extra_nonce = rand::rngs::OsRng.next_u64();
                        let tpl = mempool.build_mining_template(
                            store,
                            &recent,
                            payout_owner,
                            extra_nonce,
                            ts,
                        );
                        let exp_target = store.expected_next_target();
                        let tx_count = tpl.transactions.len();
                        let fees: u64 = tpl
                            .transactions
                            .iter()
                            .skip(1)
                            .filter_map(|t| match &t.body {
                                upow_primitives::TxBody::Normal(nb) => Some(nb.fee),
                                _ => None,
                            })
                            .sum();
                        Ok((tpl, exp_target, tx_count, fees))
                    })();
                let _ = reply.send(res);
            }
            ActorCmd::CommitMinedBlock {
                block,
                expected_epoch,
                expires_at_unix,
                reply,
            } => {
                if unix_now_secs() > expires_at_unix
                    || expected_epoch != scheduler.current_mining_epoch()
                    || block.header.parent_id != store.tip().block_id
                {
                    let _ = reply.send(Ok(false));
                    continue;
                }
                let mut st_mv = store_slot.take().unwrap();
                let wres = scheduler.with_scratch_blocking(move |scratch| {
                    let r = st_mv.apply_block(&block, scratch).map(|_| ());
                    (st_mv, r)
                });
                match wres {
                    Err(e) => {
                        let _ = reply.send(Err(NodeError::Sync(SyncError::Pow(e))));
                        // Store was moved into closure and dropped on WorkerStopped; exit cleanly.
                        break;
                    }
                    Ok((st_ret, apply_res)) => {
                        store_slot = Some(st_ret);
                        let st_now = store_slot.as_mut().unwrap();
                        match apply_res {
                            Ok(()) => {
                                let _ = mempool.on_new_tip_committed(st_now, &[], Instant::now());
                                flush_mempool_events(
                                    &mempool,
                                    &mut last_mp_event_seq,
                                    &boot_id,
                                    &event_log,
                                );
                                if let Some(keep) = prune_horizon {
                                    let _ = run_prune_checked(
                                        st_now,
                                        keep,
                                        &mut last_prune_error,
                                        &mut prune_error_count,
                                        &boot_id,
                                        &event_log,
                                    );
                                }
                                publish_hello(st_now);
                                scheduler.bump_mining_epoch();
                                let _ = reply.send(Ok(true));
                            }
                            Err(e) => {
                                let _ = reply.send(Err(NodeError::from(e)));
                            }
                        }
                    }
                }
            }
            ActorCmd::PruneNow { keep_recent, reply } => {
                let result = run_prune_checked(
                    store,
                    keep_recent,
                    &mut last_prune_error,
                    &mut prune_error_count,
                    &boot_id,
                    &event_log,
                );
                publish_hello(store);
                let _ = reply.send(result);
            }
            ActorCmd::ComputeFingerprint { reply } => {
                let _ = reply.send(store.compute_state_fingerprint().map_err(NodeError::from));
            }
        }
    }
    let _ = (ErrorClass::IoOrDb, prune_horizon);
}
