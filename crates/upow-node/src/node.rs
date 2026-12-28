//! Live multi-peer node orchestration (`UPOW-DEVNET-0.8-A`, Phase 8.4E).
//!
//! Architecture (deadlock-free DAG):
//! - Single-writer `StoreActor` on a dedicated OS thread owns `SqliteChainStore`, `BlockSpool`,
//!   `SyncEngine`, and `Mempool`. Receives bounded `ActorCmd` (`mpsc` cap = 64).
//! - Global `PowScheduler` owns exactly **1** `128 MiB` `ConsensusPowScratch` (shared by header
//!   verification, block apply/reorg via `with_scratch_blocking`, and explicit opt-in local mining).
//! - `NoiseTransport` TCP listener + manual peer dialer run on `tokio`, relaying headers,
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
    Envelope, HelloMsg, NetMessage, NodeIdentity, NoiseTransport, NotFoundReason, PeerId,
    PeerLimits, PeerRegistry, RejectCode, HANDSHAKE_TIMEOUT, IDLE_TIMEOUT, MAX_HEADERS_PER_MSG,
    P2P_PROTOCOL_VERSION, SERVICE_ARCHIVE, SERVICE_PRUNED, SERVICE_TX_RELAY, SMALL_MSG_TIMEOUT,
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
    /// Optional clock override for deterministic devnet tests (soft-future checks only).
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

    pub fn devnet_low1g(data_dir: PathBuf, listen_addr: SocketAddr) -> Self {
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
        payouts: Vec<(Hash384, u64)>,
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
    req_seq: AtomicU64,
    shutdown: AtomicBool,
    shutdown_notify: Notify,
}

impl NetShared {
    fn next_req_id(&self) -> u64 {
        self.req_seq.fetch_add(1, Ordering::Relaxed) + 1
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
        let manifest = ChainManifest::devnet_08_a();

        let store = SqliteChainStore::open_devnet(&db_path, cfg.profile, cfg.owner_index_enabled)?;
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
        let identity = NodeIdentity::generate()
            .map_err(|e| NodeError::Network(format!("identity keygen failed: {e}")))?;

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
                    configured_peer_count,
                    actor_boot_id,
                    actor_event_log,
                    lock_file,
                );
            })
            .map_err(|e| NodeError::Network(format!("spawn store actor failed: {e}")))?;

        let handle = NodeHandle {
            actor_tx,
            hello_rx,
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

        // Inbound TCP listener task
        let accept_handle = handle.clone();
        let accept_net = Arc::clone(&net);
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = accept_net.shutdown_notify.notified() => break,
                    res = listener.accept() => {
                        match res {
                            Ok((stream, addr)) => {
                                let h = accept_handle.clone();
                                tokio::spawn(async move {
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
                        let pids = sync_net.peer_ids();
                        if pids.is_empty() {
                            continue;
                        }
                        let pid = pids[rr % pids.len()];
                        rr = rr.wrapping_add(1);
                        if let Ok(locator) = sync_handle.build_locator().await {
                            sync_net.send_to(
                                &pid,
                                NetMessage::GetHeaders {
                                    locator,
                                    stop_id: Hash384::ZERO,
                                },
                            );
                        }
                        if let Ok(BodySyncPlan::NeedBodies {
                            missing_block_ids, ..
                        }) = sync_handle.plan_body_sync().await
                        {
                            let _ = sync_handle.apply_ready_bodies().await;
                            for (i, bid) in missing_block_ids.into_iter().take(8).enumerate() {
                                let target_pid = pids[(rr + i) % pids.len()];
                                sync_net.send_to(&target_pid, NetMessage::GetBlock(bid));
                            }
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
        self.send_cmd(|reply| ActorCmd::Status { peer_count, reply })
            .await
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
        self.send_cmd(|reply| ActorCmd::ListOwnerUtxos {
            owner,
            limit,
            cursor,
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

    /// Explicit opt-in local devnet mining (NEVER started automatically).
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

    pub async fn build_mining_template_with_payouts_cmd(
        &self,
        payouts: Vec<(Hash384, u64)>,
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
    let mut transport = if inbound {
        NoiseTransport::accept(stream, &node.net.identity).await
    } else {
        NoiseTransport::connect(stream, &node.net.identity).await
    }
    .map_err(|e| NodeError::Network(e.to_string()))?;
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
        reg.admit_peer(peer_id, addr.ip(), inbound, &remote_hello, Instant::now())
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
        }),
    );

    tokio::spawn(run_peer(
        node, transport, addr, peer_id, out_tx, out_rx, close,
    ));
    Ok(())
}

async fn run_peer(
    node: NodeHandle,
    transport: NoiseTransport,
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
        let _ = out_tx.try_send(Envelope {
            req_id: node.net.next_req_id(),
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
                    NetMessage::Pong(_) | NetMessage::Hello(_) => {}
                    NetMessage::GetHeaders { locator, stop_id } => {
                        if let Ok(resp) = node.handle_get_headers(locator, stop_id).await {
                            let _ = out_tx.try_send(Envelope {
                                req_id: env.req_id,
                                msg: resp,
                            });
                        }
                    }
                    NetMessage::Headers(hdrs) => {
                        if hdrs.is_empty() {
                            continue;
                        }
                        if let Ok((new_ids, full_batch)) = node.admit_headers(hdrs, peer_id).await {
                            if full_batch {
                                if let Ok(loc) = node.build_locator().await {
                                    let _ = out_tx.try_send(Envelope {
                                        req_id: node.net.next_req_id(),
                                        msg: NetMessage::GetHeaders {
                                            locator: loc,
                                            stop_id: Hash384::ZERO,
                                        },
                                    });
                                }
                            }
                            if !new_ids.is_empty() {
                                if let Ok(BodySyncPlan::NeedBodies { missing_block_ids, .. }) =
                                    node.plan_body_sync().await
                                {
                                    for bid in missing_block_ids.into_iter().take(4) {
                                        let _ = out_tx.try_send(Envelope {
                                            req_id: node.net.next_req_id(),
                                            msg: NetMessage::GetBlock(bid),
                                        });
                                    }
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
                        if let Ok(Some(hdr)) = node.ingest_block(block_id, raw_block).await {
                            node.net.broadcast_except(Some(peer_id), NetMessage::Headers(vec![hdr]));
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
                    NetMessage::NotFound { reason, .. } => {
                        let _ = reason;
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
    configured_peer_count: usize,
    boot_id: String,
    event_log: Arc<Mutex<NodeEventLog>>,
    _data_dir_lock: std::fs::File,
) {
    let manifest = ChainManifest::devnet_08_a();
    let sync = SyncEngine::new(manifest.clone(), archive_enabled);
    let mut mempool = Mempool::new(mempool_cfg, store.tip().block_id, store.tip().height);
    let mut last_mp_event_seq: u64 = 0;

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
            ActorCmd::Shutdown => break,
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
                    let has_more = rows.len() > capped;
                    let page = &rows[..rows.len().min(capped)];
                    let next_cursor = if has_more {
                        page.last()
                            .map(|(op, _)| format!("{sv}:{}:{}", op.txid.to_hex(), op.output_index))
                    } else {
                        None
                    };
                    Ok(OwnerUtxoPageView {
                        owner: owner.to_hex(),
                        tip_id: tip_id.to_hex(),
                        tip_height: store.tip().height,
                        state_version: sv,
                        items: page
                            .iter()
                            .map(|(op, rec)| OwnerUtxoItem {
                                txid: op.txid.to_hex(),
                                vout: op.output_index,
                                amount_atomic: rec.amount.to_string(),
                                created_height: rec.created_height,
                                is_coinbase: rec.is_coinbase,
                            })
                            .collect(),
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
                const MAX_ACTIVITY_SCAN_BLOCKS: u64 = 20_000;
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
                    let floor_h = pruned_below
                        .saturating_add(1)
                        .max(tip_h.saturating_sub(MAX_ACTIVITY_SCAN_BLOCKS.saturating_sub(1)));
                    let mut history_complete = pruned_below == 0 && floor_h <= 1;
                    let mut history_from_height = tip_h;
                    let mut matched: Vec<OwnerActivityItem> = Vec::new();
                    let need_count = offset.saturating_add(capped_limit).saturating_add(1);

                    for h in (floor_h..=tip_h).rev() {
                        if h == 0 {
                            continue;
                        }
                        history_from_height = h;
                        let Some(bid) = store.get_active_block_id_at(h)? else {
                            history_complete = false;
                            continue;
                        };
                        let Some(raw) = store.get_block_bytes(&bid)? else {
                            history_complete = false;
                            continue;
                        };
                        let Ok(blk) = Block::decode(&raw) else {
                            history_complete = false;
                            continue;
                        };
                        let spent_by_ord = store.get_block_spent_by_tx_ord(&bid).ok();
                        let bid_hex = bid.to_hex();
                        for (ord, tx) in blk.transactions.iter().enumerate() {
                            let (kind, net_i128, received_u64, fee_u64, burn_u64) = match &tx.body {
                                TxBody::Coinbase(cb) => {
                                    let rec = cb
                                        .outputs
                                        .iter()
                                        .filter(|o| o.owner == owner)
                                        .map(|o| o.amount)
                                        .sum::<u64>();
                                    if rec == 0 {
                                        continue;
                                    }
                                    ("reward", i128::from(rec), rec, 0u64, 0u64)
                                }
                                TxBody::Normal(nb) => {
                                    let rec = nb
                                        .outputs
                                        .iter()
                                        .filter(|o| o.owner == owner)
                                        .map(|o| o.amount)
                                        .sum::<u64>();
                                    let (spent, authorized_from_undo) = match spent_by_ord
                                        .as_ref()
                                        .and_then(|m| m.get(&ord))
                                    {
                                        Some(inputs) => {
                                            let s = inputs
                                                .iter()
                                                .filter(|(own, _)| *own == owner)
                                                .map(|(_, amt)| *amt)
                                                .sum::<u64>();
                                            (s, s > 0)
                                        }
                                        None => {
                                            let auth = tx
                                                .witness
                                                .groups
                                                .iter()
                                                .any(|g| owner_commitment(&g.public_key) == owner);
                                            (0u64, auth)
                                        }
                                    };
                                    if rec == 0 && spent == 0 && !authorized_from_undo {
                                        continue;
                                    }
                                    let net = i128::from(rec) - i128::from(spent);
                                    let k = if authorized_from_undo || spent > 0 || net < 0 {
                                        "outgoing"
                                    } else {
                                        "incoming"
                                    };
                                    (k, net, rec, nb.fee, nb.burn)
                                }
                            };
                            if direction != "all" && direction != kind {
                                continue;
                            }
                            let Ok(body_bytes) = tx.body.encode() else {
                                continue;
                            };
                            matched.push(OwnerActivityItem {
                                txid: tx_id(&body_bytes).to_hex(),
                                kind: kind.to_string(),
                                net_atomic: net_i128.to_string(),
                                received_atomic: received_u64.to_string(),
                                height: h,
                                block_id: bid_hex.clone(),
                                confirmations: tip_h.saturating_sub(h).saturating_add(1),
                                fee_atomic: fee_u64.to_string(),
                                burn_atomic: burn_u64.to_string(),
                            });
                            if matched.len() >= need_count {
                                break;
                            }
                        }
                        if matched.len() >= need_count {
                            break;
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
                    if tip_h == 0 {
                        history_from_height = 0;
                    }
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
                    let start_h = before_height
                        .map(|b| b.saturating_sub(1).min(tip_h))
                        .unwrap_or(tip_h);
                    let mut blocks = Vec::with_capacity(cap);
                    let mut h_opt = Some(start_h);
                    while blocks.len() < cap {
                        let Some(h) = h_opt else { break };
                        if let Some(bid) = store.get_active_block_id_at(h)? {
                            let hdr = store.get_header_info(&bid)?;
                            let raw_opt = store.get_block_bytes(&bid)?;
                            let pruned = store.is_block_pruned(&bid)? || (raw_opt.is_none() && h > 0 && h <= pruned_below);
                            let (tx_count, raw_bytes, miner_owner_hex, reward_atomic) =
                                match raw_opt {
                                    Some(raw) => {
                                        let len = raw.len();
                                        if let Ok(blk) = Block::decode(&raw) {
                                            let (m, r) = blk
                                                .transactions
                                                .first()
                                                .and_then(|tx| match &tx.body {
                                                    TxBody::Coinbase(cb) => {
                                                        let total: u64 = cb
                                                            .outputs
                                                            .iter()
                                                            .fold(0u64, |acc, o| acc.saturating_add(o.amount));
                                                        cb.outputs
                                                            .first()
                                                            .map(|o| (o.owner.to_hex(), total.to_string()))
                                                    }
                                                    _ => None,
                                                })
                                                .map(|(m, r)| (Some(m), Some(r)))
                                                .unwrap_or((None, None));
                                            (Some(blk.transactions.len()), Some(len), m, r)
                                        } else {
                                            (None, Some(len), None, None)
                                        }
                                    }
                                    None => (None, None, None, None),
                                };
                            if let Some(hi) = hdr {
                                blocks.push(RecentBlockSummary {
                                    height: h,
                                    block_id: bid.to_hex(),
                                    parent_id: hi.header.parent_id.to_hex(),
                                    timestamp: hi.header.timestamp,
                                    cum_work_hex: hex::encode(hi.cum_work.to_be_bytes_64()),
                                    target_hex: hex::encode(hi.header.target.0),
                                    tx_count,
                                    raw_bytes,
                                    pruned,
                                    miner_owner_hex,
                                    reward_atomic,
                                });
                            }
                        }
                        h_opt = h.checked_sub(1);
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
                    if let Some(raw) = raw_opt {
                        let raw_len = raw.len();
                        let blk = Block::decode(&raw)
                            .map_err(|e| NodeError::Network(format!("block decode: {e}")))?;
                        let spent_by_ord = store.get_block_spent_by_tx_ord(&bid).ok();
                        let tx_total = blk.transactions.len();
                        let (miner_owner_hex, reward_atomic) = blk
                            .transactions
                            .first()
                            .and_then(|tx| match &tx.body {
                                TxBody::Coinbase(cb) => {
                                    let total: u64 = cb
                                        .outputs
                                        .iter()
                                        .fold(0u64, |acc, o| acc.saturating_add(o.amount));
                                    cb.outputs
                                        .first()
                                        .map(|o| (Some(o.owner.to_hex()), Some(total.to_string())))
                                }
                                _ => None,
                            })
                            .unwrap_or((None, None));
                        let mut transactions = Vec::new();
                        for (ord, tx) in blk.transactions.iter().enumerate().skip(offset).take(cap) {
                            let Ok(body_bytes) = tx.body.encode() else {
                                continue;
                            };
                            let tid = tx_id(&body_bytes).to_hex();
                            match &tx.body {
                                TxBody::Coinbase(cb) => {
                                    let outs: Vec<(String, String)> = cb
                                        .outputs
                                        .iter()
                                        .map(|o| (o.owner.to_hex(), o.amount.to_string()))
                                        .collect();
                                    let amt: u64 = cb
                                        .outputs
                                        .iter()
                                        .fold(0u64, |acc, o| acc.saturating_add(o.amount));
                                    transactions.push(BlockDetailTxItem {
                                        txid: tid,
                                        kind: "reward".into(),
                                        sender_owners_hex: Vec::new(),
                                        outputs: outs,
                                        transferred_atomic: amt.to_string(),
                                        fee_atomic: "0".into(),
                                        burn_atomic: "0".into(),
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
                                    let transferred: u64 = nb
                                        .outputs
                                        .iter()
                                        .filter(|o| !sender_owners.contains(&o.owner.to_hex()))
                                        .map(|o| o.amount)
                                        .sum();
                                    transactions.push(BlockDetailTxItem {
                                        txid: tid,
                                        kind: "transfer".into(),
                                        sender_owners_hex: sender_owners,
                                        outputs,
                                        transferred_atomic: transferred.to_string(),
                                        fee_atomic: nb.fee.to_string(),
                                        burn_atomic: nb.burn.to_string(),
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
                            reward_atomic,
                            transactions,
                            next_offset,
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
                    .map(|receipt| (receipt, raw))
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
                    (|| -> Result<Option<(BlockHeader, u64, Vec<Hash384>)>, NodeError> {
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
                                Ok(Some((header, common_ancestor_height, branch_block_ids)))
                            }
                            _ => Ok(None),
                        }
                    })();
                let res = match ready_plan {
                    Ok(None) => Ok(None),
                    Err(e) => Err(e),
                    Ok(Some((hdr, common_ancestor_height, branch))) => {
                        let mut st_mv = store_slot.take().unwrap();
                        let sp_mv = spool_slot.take().unwrap();
                        let mut sy_mv = sync_slot.take().unwrap();
                        let old_tip_id = st_mv.tip().block_id;
                        let old_tip_h = st_mv.tip().height;
                        let is_reorg_op = common_ancestor_height < old_tip_h;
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
                            Err(e) => Err(NodeError::Sync(SyncError::Pow(e))),
                            Ok((st_ret, sp_ret, sy_ret, apply_res)) => {
                                store_slot = Some(st_ret);
                                spool_slot = Some(sp_ret);
                                sync_slot = Some(sy_ret);
                                let st_now = store_slot.as_mut().unwrap();
                                let result = match apply_res {
                                    Ok(new_tip) => {
                                        let mp_stats = mempool.on_new_tip_committed(
                                            st_now,
                                            &[],
                                            Instant::now(),
                                        );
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
                        let ts = if let Some(base) = base_timestamp {
                            base.saturating_add(i.saturating_mul(120))
                                .max(st_ref.tip().timestamp.saturating_add(1))
                        } else {
                            st_ref.tip().timestamp.saturating_add(120)
                        };
                        let recent = match st_ref.load_recent_timestamps() {
                            Ok(r) => r,
                            Err(e) => {
                                err_opt = Some(e.into());
                                break;
                            }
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
                            err_opt = Some(NodeError::Sync(SyncError::Pow(e)));
                            break;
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
                        let ts = now_unix().max(store.tip().timestamp.saturating_add(1));
                        let recent = store.load_recent_timestamps()?;
                        let extra_nonce = rand::rngs::OsRng.next_u64();
                        let tpl = mempool.build_mining_template_with_payouts(
                            store,
                            &recent,
                            &payouts,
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
                        let ts = now_unix().max(store.tip().timestamp.saturating_add(1));
                        let recent = store.load_recent_timestamps()?;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn peer_admission_and_hello_complete_while_mining_waits_for_scratch() {
        let dir = tempfile::tempdir().unwrap();
        let listener = "127.0.0.1:0".parse().unwrap();
        let source = RunningNode::start(NodeConfig::devnet_low1g(
            dir.path().join("source"),
            listener,
        ))
        .await
        .unwrap();
        let peer = RunningNode::start(NodeConfig::devnet_low1g(dir.path().join("peer"), listener))
            .await
            .unwrap();

        let scheduler = source.handle.scheduler.clone();
        let (held_tx, held_rx) = oneshot::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let guard = tokio::task::spawn_blocking(move || {
            scheduler.with_scratch_blocking(move |_| {
                held_tx.send(()).unwrap();
                let _ = release_rx.recv();
            })
        });
        held_rx.await.unwrap();

        let (reply, mut mined) = oneshot::channel();
        source
            .handle
            .actor_tx
            .send(ActorCmd::MineBlocksLocal {
                count: 1,
                miner_owner: Hash384([7; 48]),
                base_timestamp: None,
                reply,
            })
            .await
            .unwrap();

        let connected = tokio::time::timeout(
            Duration::from_secs(5),
            peer.handle.dial_peer(source.handle.p2p_listen_addr()),
        )
        .await;
        let registered = peer.handle.net.peer_count();
        let hello =
            tokio::time::timeout(Duration::from_secs(1), source.handle.build_hello(41)).await;
        assert!(matches!(
            mined.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ));
        release_tx.send(()).unwrap();
        guard.await.unwrap().unwrap();

        connected.unwrap().unwrap();
        assert_eq!(registered, 1);
        let hello = hello.unwrap().unwrap();
        assert_eq!(hello.tip_id, ChainManifest::devnet_08_a().genesis_id);
        assert_eq!(hello.tip_height, 0);
        assert_eq!(hello.nonce, 41);

        let (ids, _) = mined.await.unwrap().unwrap();
        let updated = source.handle.build_hello(42).await.unwrap();
        assert_eq!(updated.tip_height, 1);
        assert_eq!(updated.tip_id, ids[0]);
        assert_eq!(updated.nonce, 42);

        peer.handle.shutdown().await;
        source.handle.shutdown().await;
    }

    #[tokio::test]
    async fn node_events_and_tx_status_lifecycle_fields() {
        let dir = tempfile::tempdir().unwrap();
        let listener = "127.0.0.1:0".parse().unwrap();
        let n1 = RunningNode::start(NodeConfig::devnet_low1g(dir.path().join("n1"), listener))
            .await
            .unwrap();
        let st0 = n1.handle.status().await.unwrap();
        assert!(!st0.boot_id.is_empty());
        assert_eq!(st0.sync_stage, "no_peers");

        let ev0 = n1.handle.list_events(0, 50);
        assert!(ev0.iter().any(|e| e.event_type == "node_started"));

        let n2 = RunningNode::start(NodeConfig::devnet_low1g(dir.path().join("n2"), listener))
            .await
            .unwrap();
        n2.handle.dial_peer(n1.handle.p2p_listen_addr()).await.unwrap();
        tokio::time::sleep(Duration::from_millis(150)).await;
        let ev1 = n1.handle.list_events(0, 50);
        assert!(ev1.iter().any(|e| e.event_type == "peer_connected"));

        let st1 = n1.handle.status().await.unwrap();
        assert_eq!(st1.sync_stage, "synced");

        let _ = n1.handle.prune_now(512).await.unwrap();
        let ev2 = n1.handle.list_events(0, 100);
        assert!(ev2.iter().any(|e| e.event_type == "prune_result"));

        let missing_tx = n1
            .handle
            .get_tx_status(Hash384([0x44; 48]), None, None, Some(1))
            .await
            .unwrap();
        assert_eq!(missing_tx.status, "unknown");
        assert_eq!(missing_tx.confirmation_depth, 0);
        assert!(missing_tx.first_confirmed_block_height.is_none());

        n2.handle.shutdown().await;
        n1.handle.shutdown().await;
    }

    #[tokio::test]
    async fn node_owner_activity_and_mining_job_chain_binding_and_wrong_branch_guard() {
        use upow_consensus::UtxoRecord;
        use upow_primitives::{Hash256, DEVNET_CHAIN_ID_BYTES};
        use upow_wallet::{prepare_transfer_plan, sign_transfer_plan, AddressNetwork, WalletKeystore};

        let dir = tempfile::tempdir().unwrap();
        let gen_ts = ChainManifest::devnet_08_a().genesis_timestamp;
        let mut cfg = NodeConfig::devnet_low1g(dir.path().join("n"), "127.0.0.1:0".parse().unwrap());
        cfg.clock_override_unix = Some(Arc::new(AtomicU64::new(gen_ts + 80_000)));
        let node = RunningNode::start(cfg).await.unwrap();

        let alice = WalletKeystore::generate(AddressNetwork::Devnet).unwrap();
        let bob = WalletKeystore::generate(AddressNetwork::Devnet).unwrap();

        // Mine 101 blocks so block 1 coinbase is mature for spending at height 102.
        node.handle
            .mine_blocks_local(101, alice.owner, Some(gen_ts + 80_000))
            .await
            .unwrap();

        let utxos = node
            .handle
            .list_owner_utxos(alice.owner, 200, None)
            .await
            .unwrap();
        let first = utxos
            .items
            .iter()
            .find(|u| u.created_height == 1)
            .expect("coinbase at height 1");
        let plan = prepare_transfer_plan(
            AddressNetwork::Devnet,
            Hash256(DEVNET_CHAIN_ID_BYTES),
            101,
            &[(
                OutPoint {
                    txid: Hash384::from_hex(&first.txid).unwrap(),
                    output_index: first.vout,
                },
                UtxoRecord {
                    amount: first.amount_atomic.parse().unwrap(),
                    owner: alice.owner,
                    created_height: first.created_height,
                    is_coinbase: first.is_coinbase,
                },
            )],
            alice.owner,
            &bob.address,
            2_000_000,
            100_000,
            50_000,
        )
        .unwrap();
        let pkt = sign_transfer_plan(alice.keypair(), &plan).unwrap();
        let raw = hex::decode(&pkt.raw_tx_hex).unwrap();
        let _ = node.handle.submit_raw_tx(raw, None).await.unwrap();
        node.handle
            .mine_blocks_local(1, alice.owner, Some(gen_ts + 12_500))
            .await
            .unwrap();

        // Node-side verified owner activity: Alice outgoing with exact fee & burn.
        let alice_out = node
            .handle
            .list_owner_activity(alice.owner, "outgoing".into(), 0, 10)
            .await
            .unwrap();
        assert_eq!(alice_out.source, "node_verified");
        assert!(alice_out.history_complete);
        assert_eq!(alice_out.activity.len(), 1);
        assert_eq!(alice_out.activity[0].txid, pkt.txid_hex);
        assert_eq!(alice_out.activity[0].fee_atomic, "100000");
        assert_eq!(alice_out.activity[0].burn_atomic, "50000");
        assert_eq!(alice_out.activity[0].height, 102);
        assert_eq!(alice_out.activity[0].confirmations, 1);

        // Bob incoming activity.
        let bob_in = node
            .handle
            .list_owner_activity(bob.owner, "incoming".into(), 0, 10)
            .await
            .unwrap();
        assert_eq!(bob_in.activity.len(), 1);
        assert_eq!(bob_in.activity[0].net_atomic, "2000000");
        assert_eq!(bob_in.activity[0].received_atomic, "2000000");

        // Pagination check on Alice's rewards (102 rewards total).
        let r0 = node
            .handle
            .list_owner_activity(alice.owner, "reward".into(), 0, 50)
            .await
            .unwrap();
        assert_eq!(r0.activity.len(), 50);
        assert_eq!(r0.next_offset, Some(50));

        // Mining job carries exact chain_id_hex, parent_id_hex, height, and expires_at_unix.
        let st = node.handle.status().await.unwrap();
        let job = node
            .handle
            .issue_mining_job(alice.owner, 15, 64)
            .await
            .unwrap();
        assert_eq!(
            job.chain_id_hex,
            ChainManifest::devnet_08_a().chain_id.to_hex()
        );
        assert_eq!(job.parent_id_hex, st.active_tip.id);
        assert_eq!(job.height, st.active_tip.height + 1);
        assert!(job.expires_at_unix >= job.issued_at_unix + 5);

        node.handle.shutdown().await;
    }

    #[tokio::test]
    async fn configured_peer_node_reports_syncing_before_genesis_sync_and_blocks_job() {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = NodeConfig::devnet_low1g(dir.path().join("n"), "127.0.0.1:0".parse().unwrap());
        // Closed unreachable loopback port (won't connect).
        cfg.initial_peers = vec!["127.0.0.1:1".parse().unwrap()];
        let node = RunningNode::start(cfg).await.unwrap();

        let ms = node.handle.node_mining_status().await.unwrap();
        assert!(ms.syncing, "configured peer node at genesis with 0 peers must wait for sync");
        let err = node
            .handle
            .issue_mining_job(Hash384([0x11; 48]), 15, 32)
            .await
            .expect_err("must refuse job issuance while waiting for sync");
        assert!(err.to_string().contains("waiting_for_sync"));

        node.handle.shutdown().await;
    }

    #[test]
    fn node_config_for_profile_scales_all_resource_subsystems() {
        let dir = PathBuf::from("test-dir");
        let addr: SocketAddr = "127.0.0.1:0".parse().unwrap();
        let low_alias = NodeConfig::devnet_low1g(dir.clone(), addr);
        let low = NodeConfig::for_profile(dir.clone(), addr, StorageProfile::LowMem1GiB);
        let bal = NodeConfig::for_profile(dir.clone(), addr, StorageProfile::Balanced2GiB);
        let desk = NodeConfig::for_profile(dir, addr, StorageProfile::Desktop);

        assert_eq!(low_alias.profile, StorageProfile::LowMem1GiB);
        assert_eq!(low_alias.spool_max_bytes, low.spool_max_bytes);
        assert_eq!(low_alias.mempool_config.max_bytes, low.mempool_config.max_bytes);
        assert_eq!(
            low_alias.mempool_config.max_txs_per_peer_window,
            low.mempool_config.max_txs_per_peer_window
        );
        assert_eq!(low_alias.pow_config.max_queue_total, low.pow_config.max_queue_total);
        assert_eq!(low_alias.peer_limits.max_inbound, low.peer_limits.max_inbound);

        assert_eq!(low.spool_max_bytes, 128 * 1024 * 1024);
        assert_eq!(bal.spool_max_bytes, 256 * 1024 * 1024);
        assert_eq!(desk.spool_max_bytes, 512 * 1024 * 1024);

        assert!(low.mempool_config.max_bytes < bal.mempool_config.max_bytes);
        assert!(bal.mempool_config.max_bytes < desk.mempool_config.max_bytes);
        assert!(low.mempool_config.max_tx_count < bal.mempool_config.max_tx_count);
        assert!(bal.mempool_config.max_tx_count < desk.mempool_config.max_tx_count);
        assert!(
            low.mempool_config.max_txs_per_peer_window
                < bal.mempool_config.max_txs_per_peer_window
        );
        assert!(
            bal.mempool_config.max_txs_per_peer_window
                < desk.mempool_config.max_txs_per_peer_window
        );

        assert!(low.pow_config.max_queue_total < bal.pow_config.max_queue_total);
        assert!(bal.pow_config.max_queue_total < desk.pow_config.max_queue_total);
        assert!(low.pow_config.max_queue_per_peer < bal.pow_config.max_queue_per_peer);
        assert!(bal.pow_config.max_queue_per_peer < desk.pow_config.max_queue_per_peer);

        assert!(low.peer_limits.max_inbound < bal.peer_limits.max_inbound);
        assert!(bal.peer_limits.max_inbound < desk.peer_limits.max_inbound);
        assert!(low.peer_limits.max_outbound < bal.peer_limits.max_outbound);
        assert!(bal.peer_limits.max_outbound < desk.peer_limits.max_outbound);
    }
}
