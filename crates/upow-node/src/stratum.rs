//! Post-quantum TLS 1.3 Stratum v3 + VarDiff server and client backed by durable `P2PoolEngine`.
//!
//! Security & scalability guarantees (PQ01, PQ02, K08, O17, O18, O19):
//! - Encrypted end-to-end with `PqTlsTransport` (TLS 1.3 + `SecP384r1MLKEM1024` + mutual `ML-DSA-87`).
//! - ALPN binds `stratum` service, protocol version, chain ID, and genesis ID (no cross-service mixing).
//! - Persisted pool identity (`pool-identity-v2.json`) and optional client peer pin (`PeerAuthPolicy`).
//! - K08: durable atomic PPLNS state (`p2pool-state-v1.json`) restored BEFORE advertising ready or
//!   issuing jobs; shares are durably persisted off the async hot path BEFORE sending `ShareAck`.
//! - O17: direct allocation from verified work after fee-aware transaction selection.
//! - O18: every issued `NewJob` carries an immutable `IssuedJobRecord` (`job_id`, `epoch`,
//!   `nonce_start..nonce_end`, `share_target`, `expires_at_unix`); submissions validate strictly
//!   against the job's immutable target; rate-limit keys by IP (not ephemeral session ID);
//!   client checks `Subscribed.chain_id_hex` and tracks submitted/accepted/rejected/unresolved.
//! - O19: all worker tasks are tracked in a `JoinSet` and cancelled/drained under a bounded deadline
//!   on `RunningStratumServer::shutdown`.

use std::collections::{HashMap, VecDeque};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rand::RngCore;
use serde::{Deserialize, Serialize};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, oneshot, watch, Semaphore};
use tokio::task::JoinSet;
use upow_consensus::ChainManifest;
use upow_net::{
    NodeIdentity, PeerAuthPolicy, PqTlsTransport, PqTlsWriter, TransportBindContext,
    MAX_APP_FRAME_BYTES,
};
use upow_pow::{evaluate_consensus_header_pow, ConsensusPowScratch};
use upow_primitives::{Block, BlockHeader, Hash384, Target256, U512};

use crate::node::NodeHandle;
use crate::p2pool::{
    clamp_target_between, LoadOutcome, P2PoolConfig, P2PoolEngine, P2PoolStats,
    PersistedP2PoolState, ShareAdmitResult,
};

pub const STRATUM_PROTOCOL_VERSION: u16 = 3;
const MAX_STRATUM_MSG_BYTES: usize = 32 * 1024;
const WORKER_READ_TIMEOUT: Duration = Duration::from_secs(120);
const SHUTDOWN_DRAIN_DEADLINE: Duration = Duration::from_secs(5);
const PERSIST_QUEUE_CAP: usize = 256;

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn random_hex_id() -> String {
    let mut b = [0u8; 8];
    rand::rngs::OsRng.fill_bytes(&mut b);
    hex::encode(b)
}

#[derive(Clone, Debug)]
pub struct StratumServerConfig {
    pub bind_addr: SocketAddr,
    pub fallback_payout_owner: Hash384,
    pub target_share_time_secs: u64,
    pub nonce_span: u64,
    pub job_lease_secs: u64,
    pub max_workers: usize,
    pub p2pool: P2PoolConfig,
    /// Optional path for persistent `pool-identity-v2.json`. When `None`, uses ephemeral identity.
    pub identity_path: Option<PathBuf>,
    /// Optional path for durable `p2pool-state-v1.json` (K08).
    pub state_path: Option<PathBuf>,
}

impl StratumServerConfig {
    pub fn pilot_default(bind_addr: SocketAddr, fallback_payout_owner: Hash384) -> Self {
        Self {
            bind_addr,
            fallback_payout_owner,
            target_share_time_secs: 30,
            nonce_span: 100_000,
            job_lease_secs: 90,
            max_workers: 256,
            p2pool: P2PoolConfig::default(),
            identity_path: None,
            state_path: None,
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum WorkerProfile {
    Standard,
    Mini,
}
impl WorkerProfile {
    pub fn parse(name: &str) -> Result<Self, String> {
        match name {
            "mini" => Ok(Self::Mini),
            "standard" => Ok(Self::Standard),
            _ => Err("Expected mini or standard".into()),
        }
    }
    pub fn seconds(self, standard: u64) -> u64 {
        match self {
            Self::Standard => standard.clamp(15, 30),
            Self::Mini => 45,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum StratumMsg {
    Subscribe {
        worker_name: String,
        payout_owner_hex: String,
        protocol_version: u16,
        profile: WorkerProfile,
    },
    Subscribed {
        session_id: String,
        chain_id_hex: String,
        initial_share_target_hex: String,
        profile: WorkerProfile,
        fee_bps: u16,
        min_payout: u64,
        fallback_owner_hex: String,
    },
    NewJob {
        job_id: String,
        mining_epoch: u64,
        height: u64,
        header_hex: String,
        network_target_hex: String,
        share_target_hex: String,
        nonce_start: u64,
        nonce_count: u64,
        clean_jobs: bool,
        expires_at_unix: u64,
    },
    SubmitShare {
        job_id: String,
        nonce: u64,
    },
    ShareAck {
        job_id: String,
        nonce: u64,
        accepted: bool,
        is_block: bool,
        #[serde(default)]
        new_share_target_hex: Option<String>,
        #[serde(default)]
        reason: Option<String>,
    },
    Ping,
    Pong,
    Error {
        message: String,
    },
}

/// Scales `t` by `num / den` using exact `U512` arithmetic and clamps into `[min_t, max_t]`.
pub fn scale_target(
    t: Target256,
    num: u64,
    den: u64,
    min_t: Target256,
    max_t: Target256,
) -> Target256 {
    if min_t.0 >= max_t.0 {
        return min_t;
    }
    let d = den.max(1);
    let scaled = t.to_u512().checked_mul_u64(num.max(1));
    let Some(prod) = scaled else {
        return max_t;
    };
    let bytes = prod.to_be_bytes_64();
    let mut out = [0u8; 64];
    let mut rem: u128 = 0;
    let den_u128 = u128::from(d);
    for (i, &b) in bytes.iter().enumerate() {
        let cur = (rem << 8) | u128::from(b);
        out[i] = (cur / den_u128) as u8;
        rem = cur % den_u128;
    }
    clamp_target_between(U512::from_be_bytes_64(&out), min_t, max_t)
}

/// Per-worker variable difficulty controller.
#[derive(Clone, Debug)]
pub struct VarDiffState {
    pub share_target: Target256,
    recent_share_times: VecDeque<Instant>,
    target_share_secs: u64,
}

impl VarDiffState {
    pub fn new(initial: Target256, target_share_secs: u64) -> Self {
        Self {
            share_target: initial,
            recent_share_times: VecDeque::with_capacity(8),
            target_share_secs: target_share_secs.max(1),
        }
    }

    /// Records an accepted share and returns `Some(new_target)` when difficulty retargets.
    pub fn record_share(
        &mut self,
        now: Instant,
        min_network_target: Target256,
        max_share_target: Target256,
    ) -> Option<Target256> {
        if self.recent_share_times.len() >= 8 {
            self.recent_share_times.pop_front();
        }
        self.recent_share_times.push_back(now);
        if self.recent_share_times.len() < 2 {
            return None;
        }
        let elapsed_secs = now
            .duration_since(*self.recent_share_times.front().unwrap())
            .as_secs_f64();
        let avg = elapsed_secs / ((self.recent_share_times.len() - 1) as f64);
        let goal = self.target_share_secs as f64;
        let next = if avg < goal * 0.5 {
            scale_target(
                self.share_target,
                1,
                2,
                min_network_target,
                max_share_target,
            )
        } else if avg > goal * 2.0 {
            scale_target(
                self.share_target,
                2,
                1,
                min_network_target,
                max_share_target,
            )
        } else {
            return None;
        };
        if next != self.share_target {
            self.share_target = next;
            self.recent_share_times.clear();
            self.recent_share_times.push_back(now);
            Some(next)
        } else {
            None
        }
    }
}

/// Immutable job assignment bound to a single `job_id` (O18).
#[derive(Clone)]
struct IssuedJobRecord {
    tpl: Arc<SharedEpochTemplate>,
    nonce_start: u64,
    nonce_count: u64,
    share_target: Target256,
    expires_at_unix: u64,
}

struct SharedEpochTemplate {
    job_id: String,
    block: Arc<Block>,
    expected_target: Target256,
    mining_epoch: u64,
    expires_at_unix: u64,
    nonce_cursor: AtomicU64,
}

impl SharedEpochTemplate {
    fn alloc_range(&self, span: u64) -> (u64, u64) {
        let clamped = span.max(1);
        loop {
            let cur = self.nonce_cursor.load(Ordering::Relaxed);
            let (start, next) = match cur.checked_add(clamped) {
                Some(n) => (cur, n),
                None => (0, clamped),
            };
            if self
                .nonce_cursor
                .compare_exchange_weak(cur, next, Ordering::Relaxed, Ordering::Relaxed)
                .is_ok()
            {
                return (start, clamped);
            }
        }
    }
}

struct PersistCmd {
    state: PersistedP2PoolState,
    reply: oneshot::Sender<Result<(), String>>,
}

struct PoolShared {
    node: NodeHandle,
    cfg: StratumServerConfig,
    manifest: ChainManifest,
    p2pool: Mutex<P2PoolEngine>,
    pool_scratch: Arc<Mutex<ConsensusPowScratch>>,
    template: Mutex<Option<Arc<SharedEpochTemplate>>>,
    job_watch: watch::Sender<u64>,
    shutdown_tx: watch::Sender<bool>,
    sessions: Mutex<HashMap<String, (Hash384, [u64; 2])>>,
    share_commit: tokio::sync::Mutex<()>,
    persist_tx: Option<mpsc::Sender<PersistCmd>>,
    pool_ready: AtomicBool,
}

impl PoolShared {
    async fn persist_state_if_configured(&self, state: PersistedP2PoolState) -> Result<(), String> {
        let Some(ref tx) = self.persist_tx else {
            return Ok(());
        };
        let (rtx, rrx) = oneshot::channel();
        tx.send(PersistCmd { state, reply: rtx })
            .await
            .map_err(|_| "pool persistence worker stopped".to_string())?;
        rrx.await
            .map_err(|_| "pool persistence reply dropped".to_string())?
    }
}

async fn rebuild_shared_template(
    shared: &Arc<PoolShared>,
) -> Result<Arc<SharedEpochTemplate>, String> {
    if !shared.pool_ready.load(Ordering::SeqCst) {
        return Err("pool is not ready (recovery incomplete)".into());
    }
    let epoch = shared.node.current_mining_epoch();
    let weights = shared
        .p2pool
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .window_weights(shared.cfg.fallback_payout_owner);
    let (final_blk, final_target, _, _) = shared
        .node
        .build_mining_template_with_payouts_cmd(weights)
        .await
        .map_err(|e| e.to_string())?;
    if shared.node.current_mining_epoch() != epoch {
        return Err("tip changed during template creation".into());
    }

    let tpl = Arc::new(SharedEpochTemplate {
        job_id: random_hex_id(),
        block: Arc::new(final_blk),
        expected_target: final_target,
        mining_epoch: epoch,
        expires_at_unix: unix_now().saturating_add(shared.cfg.job_lease_secs.max(10)),
        nonce_cursor: AtomicU64::new(rand::rngs::OsRng.next_u64()),
    });
    *shared.template.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::clone(&tpl));
    shared.job_watch.send_modify(|n| *n = n.wrapping_add(1));
    Ok(tpl)
}

pub struct RunningStratumServer {
    local_addr: SocketAddr,
    shared: Arc<PoolShared>,
    accept_task: tokio::task::JoinHandle<()>,
    epoch_task: tokio::task::JoinHandle<()>,
    persist_task: Option<std::thread::JoinHandle<()>>,
    worker_join_rx: Arc<tokio::sync::Mutex<JoinSet<()>>>,
}

impl RunningStratumServer {
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    pub fn bind_addr(&self) -> SocketAddr {
        self.local_addr
    }

    pub fn stats(&self) -> P2PoolStats {
        self.shared
            .p2pool
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .stats()
    }

    pub fn public_sample(&self) -> serde_json::Value {
        let target = self
            .shared
            .template
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|t| t.expected_target);
        let mut sessions: Vec<[u64; 2]> = self
            .shared
            .sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .map(|v| v.1)
            .collect();
        sessions.sort_unstable_by(|a, b| b.cmp(a));
        let eng = self.shared.p2pool.lock().unwrap_or_else(|e| e.into_inner());
        let stats = eng.stats();
        let now = unix_now();
        serde_json::json!({
            "network": upow_primitives::NETWORK_NAME,
            "genesis": self.shared.manifest.genesis_id.to_hex(),
            "observed_at": now,
            "workers": sessions.len(),
            "session_counts": sessions,
            "round_effort_pct": target.and_then(|t| eng.current_round_effort_pct(&t)),
            "miners": stats.unique_miners,
            "accepted": stats.total_shares_accepted,
            "window_shares": stats.window_len,
            "window_work": eng.config().window_work.to_string(),
            "record_limit": eng.config().pplns_window_shares,
            "candidates": stats.main_blocks_found,
            "hashrate": eng.sampled_hashrate(now)
        })
    }

    pub fn active_workers(&self) -> usize {
        self.shared
            .sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .len()
    }

    pub fn is_ready(&self) -> bool {
        self.shared.pool_ready.load(Ordering::SeqCst)
    }

    /// Gracefully drains all Stratum worker tasks and persistence worker under a bounded deadline (O19).
    pub async fn shutdown(mut self) {
        self.shared.pool_ready.store(false, Ordering::SeqCst);
        let _ = self.shared.shutdown_tx.send(true);
        self.accept_task.abort();
        self.epoch_task.abort();
        let _ = self.accept_task.await;
        let _ = self.epoch_task.await;

        let drain_res = tokio::time::timeout(SHUTDOWN_DRAIN_DEADLINE, async {
            let mut set = self.worker_join_rx.lock().await;
            while set.join_next().await.is_some() {}
        })
        .await;
        if drain_res.is_err() {
            let mut set = self.worker_join_rx.lock().await;
            set.abort_all();
            while set.join_next().await.is_some() {}
        }

        // Ensure no pending persistence command is left unprocessed.
        drop(self.shared);
        if let Some(h) = self.persist_task.take() {
            let _ = h.join();
        }
    }
}

pub async fn start_stratum_server(
    node: NodeHandle,
    mut cfg: StratumServerConfig,
) -> Result<RunningStratumServer, String> {
    let manifest = ChainManifest::active_network();

    if cfg.p2pool.min_payout_atomic != 0 {
        return Err("only direct zero-threshold payouts are funded".into());
    }
    match (&cfg.state_path, &cfg.identity_path) {
        (Some(st), Some(id))
            if st != id
                && st.try_exists().map_err(|e| e.to_string())?
                    == id.try_exists().map_err(|e| e.to_string())? => {}
        (None, None) => {}
        _ => return Err("incomplete pool recovery bundle".into()),
    }
    let identity = match cfg.identity_path {
        Some(ref path) => Arc::new(
            NodeIdentity::load_or_enroll(path)
                .map_err(|e| format!("pool identity load/enroll failed: {e}"))?,
        ),
        None => Arc::new(
            NodeIdentity::generate().map_err(|e| format!("pool identity generate failed: {e}"))?,
        ),
    };
    let id = identity.peer_id().to_hex();
    if cfg.p2pool.pool_id != "default-pool" && cfg.p2pool.pool_id != id {
        return Err("configured pool ID differs from the local identity".into());
    }
    cfg.p2pool.pool_id = id;
    // K08: restore & reconcile durable PPLNS state BEFORE binding, advertising ready, or issuing jobs.
    let mut engine = P2PoolEngine::new(cfg.p2pool.clone());
    let persist_task_and_tx = if let Some(ref state_path) = cfg.state_path {
        match P2PoolEngine::load_state_file(
            state_path,
            manifest.chain_id,
            manifest.genesis_id,
            &cfg.p2pool.pool_id,
        ) {
            Ok(LoadOutcome::Fresh) => {
                let initial = engine.export_state(manifest.chain_id, manifest.genesis_id);
                P2PoolEngine::write_state_atomic(state_path, &initial)
                    .map_err(|e| e.to_string())?;
            }
            Ok(LoadOutcome::Restored(st)) => {
                engine
                    .restore_from_state(st)
                    .map_err(|e| format!("pool state restore failed: {e}"))?;
            }
            Err(e) => {
                // Fail closed: NEVER silently fall back to empty pool on corrupt/incompatible state.
                return Err(format!("pool recovery failed (refusing to start): {e}"));
            }
        }
        let (tx, mut rx) = mpsc::channel::<PersistCmd>(PERSIST_QUEUE_CAP);
        let path_owned = state_path.clone();
        let jh = std::thread::Builder::new()
            .name("upow-p2pool-persist".into())
            .spawn(move || {
                while let Some(cmd) = rx.blocking_recv() {
                    let res = P2PoolEngine::write_state_atomic(&path_owned, &cmd.state)
                        .map_err(|e| e.to_string());
                    let _ = cmd.reply.send(res);
                }
            })
            .map_err(|e| format!("spawn pool persist worker failed: {e}"))?;
        Some((tx, jh))
    } else {
        None
    };

    let scratch = ConsensusPowScratch::try_new_pilot()
        .map_err(|e| format!("pool 128 MiB scratch alloc failed: {e}"))?;
    let listener = TcpListener::bind(cfg.bind_addr)
        .await
        .map_err(|e| format!("stratum bind {}: {e}", cfg.bind_addr))?;
    let local_addr = listener.local_addr().map_err(|e| e.to_string())?;

    let (job_watch, _) = watch::channel(0u64);
    let (shutdown_tx, _) = watch::channel(false);
    let max_workers = cfg.max_workers.clamp(1, 2_048);

    let (persist_tx, persist_task) = match persist_task_and_tx {
        Some((tx, jh)) => (Some(tx), Some(jh)),
        None => (None, None),
    };

    let shared = Arc::new(PoolShared {
        node: node.clone(),
        manifest,
        p2pool: Mutex::new(engine),
        pool_scratch: Arc::new(Mutex::new(scratch)),
        template: Mutex::new(None),
        job_watch,
        shutdown_tx,
        sessions: Mutex::new(HashMap::new()),
        share_commit: tokio::sync::Mutex::new(()),
        persist_tx,
        pool_ready: AtomicBool::new(true),
        cfg,
    });

    // Build initial template after state restoration completes.
    rebuild_shared_template(&shared).await?;

    let epoch_shared = Arc::clone(&shared);
    let epoch_task = tokio::spawn(async move {
        let mut rx = epoch_shared.node.subscribe_mining_epoch();
        let mut shut_rx = epoch_shared.shutdown_tx.subscribe();
        let mut last_epoch = *rx.borrow();
        let mut work = epoch_shared.node.work_updates.clone();
        let mut tick = tokio::time::interval(Duration::from_secs(1));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut refresh = Instant::now();
        let mut retry = false;
        loop {
            tokio::select! {
                _ = shut_rx.changed() => {
                    if *shut_rx.borrow() {
                        break;
                    }
                }
                changed = rx.changed() => {
                    if changed.is_err() { break; }
                    let cur = *rx.borrow();
                    if cur != last_epoch {
                        last_epoch = cur;
                        retry = rebuild_shared_template(&epoch_shared).await.is_err();
                        refresh = Instant::now();
                    }
                }
                _ = tick.tick() => {
                    if !epoch_shared.pool_ready.load(Ordering::SeqCst) { break; }
                    if work.has_changed().unwrap_or(false) || retry || refresh.elapsed() >= Duration::from_secs(30) {
                        work.borrow_and_update();
                        retry = rebuild_shared_template(&epoch_shared).await.is_err();
                        refresh = Instant::now();
                    }
                }
            }
        }
    });

    let workers = Arc::new(tokio::sync::Mutex::new(JoinSet::new()));
    let workers_accept = Arc::clone(&workers);
    let accept_shared = Arc::clone(&shared);
    let sem = Arc::new(Semaphore::new(max_workers));
    let accept_task = tokio::spawn(async move {
        let mut shut_rx = accept_shared.shutdown_tx.subscribe();
        loop {
            tokio::select! {
                _ = shut_rx.changed() => {
                    if *shut_rx.borrow() {
                        break;
                    }
                }
                res = listener.accept() => {
                    let Ok((stream, peer_addr)) = res else { continue; };
                    if !accept_shared.pool_ready.load(Ordering::SeqCst) {
                        drop(stream);
                        continue;
                    }
                    let Ok(permit) = Arc::clone(&sem).try_acquire_owned() else {
                        drop(stream);
                        continue;
                    };
                    let s = Arc::clone(&accept_shared);
                    let id = Arc::clone(&identity);
                    let mut set = workers_accept.lock().await;
                    // Reap completed workers without blocking.
                    while let Some(_) = set.try_join_next() {}
                    set.spawn(async move {
                        let _ = handle_worker_conn(stream, peer_addr, s.clone(), id).await;
                        drop(permit);
                    });
                }
            }
        }
    });

    Ok(RunningStratumServer {
        local_addr,
        shared,
        accept_task,
        epoch_task,
        persist_task,
        worker_join_rx: workers,
    })
}

async fn send_stratum_msg(writer: &mut PqTlsWriter, msg: &StratumMsg) -> Result<(), String> {
    let bytes = serde_json::to_vec(msg).map_err(|e| e.to_string())?;
    if bytes.len() > MAX_APP_FRAME_BYTES {
        return Err("stratum message oversized".into());
    }
    writer
        .send_app_frame(&bytes)
        .await
        .map_err(|e| e.to_string())
}

fn make_issued_job(
    tpl: &Arc<SharedEpochTemplate>,
    share_target: Target256,
    nonce_span: u64,
    clean_jobs: bool,
) -> (IssuedJobRecord, StratumMsg) {
    let job_id = format!("{}-{}", tpl.job_id, random_hex_id());
    let (nonce_start, nonce_count) = tpl.alloc_range(nonce_span);
    let rec = IssuedJobRecord {
        tpl: Arc::clone(tpl),
        nonce_start,
        nonce_count,
        share_target,
        expires_at_unix: tpl.expires_at_unix,
    };
    let msg = StratumMsg::NewJob {
        job_id,
        mining_epoch: tpl.mining_epoch,
        height: tpl.block.header.height,
        header_hex: hex::encode(tpl.block.header.encode()),
        network_target_hex: hex::encode(tpl.expected_target.0),
        share_target_hex: hex::encode(share_target.0),
        nonce_start,
        nonce_count,
        clean_jobs,
        expires_at_unix: tpl.expires_at_unix,
    };
    (rec, msg)
}

async fn handle_worker_conn(
    stream: TcpStream,
    peer_addr: SocketAddr,
    shared: Arc<PoolShared>,
    identity: Arc<NodeIdentity>,
) -> Result<(), String> {
    let bind = TransportBindContext::stratum_with_genesis(
        STRATUM_PROTOCOL_VERSION,
        shared.manifest.chain_id,
        shared.manifest.genesis_id,
    );
    let transport = PqTlsTransport::accept(stream, &identity, &bind)
        .await
        .map_err(|e| e.to_string())?;
    let (mut reader, mut writer) = transport.into_split();

    let first = reader
        .recv_app_frame(MAX_STRATUM_MSG_BYTES, Duration::from_secs(15))
        .await
        .map_err(|e| e.to_string())?;
    let sub_msg: StratumMsg = serde_json::from_slice(&first).map_err(|e| e.to_string())?;
    let (payout_owner, _worker_name, profile) = match sub_msg {
        StratumMsg::Subscribe {
            worker_name,
            payout_owner_hex,
            protocol_version,
            profile,
        } => {
            if protocol_version != STRATUM_PROTOCOL_VERSION {
                let _ = send_stratum_msg(
                    &mut writer,
                    &StratumMsg::Error {
                        message: "unsupported stratum protocol_version".into(),
                    },
                )
                .await;
                return Err("unsupported protocol_version".into());
            }
            let Ok(owner) = Hash384::from_hex(&payout_owner_hex) else {
                let _ = send_stratum_msg(
                    &mut writer,
                    &StratumMsg::Error {
                        message: "invalid payout_owner_hex".into(),
                    },
                )
                .await;
                return Err("invalid payout_owner_hex".into());
            };
            (owner, worker_name, profile)
        }
        _ => return Err("expected Subscribe".into()),
    };

    if _worker_name.is_empty()
        || _worker_name.len() > 64
        || _worker_name.chars().any(char::is_control)
    {
        return Err("invalid worker label".into());
    }
    struct ActiveSession<'a>(&'a Mutex<HashMap<String, (Hash384, [u64; 2])>>, &'a str);
    impl ActiveSession<'_> {
        fn record(&self, accepted: bool) {
            let mut sessions = self.0.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((_, counts)) = sessions.get_mut(self.1) {
                let value = &mut counts[usize::from(!accepted)];
                *value = value.saturating_add(1);
            }
        }
    }
    impl Drop for ActiveSession<'_> {
        fn drop(&mut self) {
            self.0
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(self.1);
        }
    }
    let session_id = random_hex_id();
    {
        // Reserve a distinct payable slot before issuing any work, including simultaneous joins.
        let ledger = shared.p2pool.lock().unwrap_or_else(|e| e.into_inner());
        let mut slots = shared.sessions.lock().unwrap_or_else(|e| e.into_inner());
        if !ledger.has_capacity(slots.values().map(|v| &v.0), payout_owner) {
            return Err("payout capacity reached".into());
        }
        slots.insert(session_id.clone(), (payout_owner, [0, 0]));
    }
    let session = ActiveSession(&shared.sessions, &session_id);
    let mut job_rx = shared.job_watch.subscribe();
    let cur_tpl_opt = shared
        .template
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let cur_tpl = match cur_tpl_opt {
        Some(t) => t,
        None => rebuild_shared_template(&shared).await?,
    };
    let initial_share_target = {
        let eng = shared.p2pool.lock().unwrap_or_else(|e| e.into_inner());
        if profile == WorkerProfile::Mini {
            eng.config().min_share_target
        } else {
            eng.expected_share_target(cur_tpl.expected_target)
        }
    };
    let mut vardiff = VarDiffState::new(
        initial_share_target,
        profile.seconds(shared.cfg.target_share_time_secs),
    );

    send_stratum_msg(
        &mut writer,
        &StratumMsg::Subscribed {
            session_id: session_id.clone(),
            chain_id_hex: shared.manifest.chain_id.to_hex(),
            initial_share_target_hex: hex::encode(vardiff.share_target.0),
            profile,
            fee_bps: 0,
            min_payout: 0,
            fallback_owner_hex: shared.cfg.fallback_payout_owner.to_hex(),
        },
    )
    .await?;

    // O18: map job_id -> immutable IssuedJobRecord (target never mutates retroactively!).
    let mut active_jobs: HashMap<String, IssuedJobRecord> = HashMap::new();
    let (init_rec, init_msg) =
        make_issued_job(&cur_tpl, vardiff.share_target, shared.cfg.nonce_span, true);
    if let StratumMsg::NewJob { ref job_id, .. } = init_msg {
        active_jobs.insert(job_id.clone(), init_rec);
    }
    send_stratum_msg(&mut writer, &init_msg).await?;

    let mut shut_rx = shared.shutdown_tx.subscribe();
    // O18: key rate limiting by client IP (not ephemeral session_id) to prevent reconnect bypass.
    let source_key = peer_addr.ip().to_string();

    loop {
        tokio::select! {
            _ = shut_rx.changed() => {
                if *shut_rx.borrow() {
                    let _ = writer.shutdown().await;
                    break;
                }
            }
            changed = job_rx.changed() => {
                if changed.is_err() {
                    break;
                }
                let latest = shared
                    .template
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone();
                if let Some(tpl) = latest {
                    if vardiff.share_target.0 < tpl.expected_target.0 { vardiff.share_target = tpl.expected_target; }
                    let (rec, msg) = make_issued_job(&tpl, vardiff.share_target, shared.cfg.nonce_span, true);
                    if let StratumMsg::NewJob { ref job_id, .. } = msg {
                        active_jobs.retain(|_, j| j.expires_at_unix >= unix_now() && j.tpl.mining_epoch == shared.node.current_mining_epoch());
                        if active_jobs.len() >= 128 {
                            if let Some(old) = active_jobs.iter().min_by_key(|(_, j)| j.expires_at_unix).map(|(k, _)| k.clone()) {
                                active_jobs.remove(&old);
                            }
                        }
                        active_jobs.insert(job_id.clone(), rec);
                    }
                    if send_stratum_msg(&mut writer, &msg).await.is_err() {
                        break;
                    }
                }
            }
            frame_res = reader.recv_app_frame(MAX_STRATUM_MSG_BYTES, WORKER_READ_TIMEOUT) => {
                let Ok(bytes) = frame_res else {
                    break;
                };
                let Ok(msg) = serde_json::from_slice::<StratumMsg>(&bytes) else {
                    break;
                };
                match msg {
                    StratumMsg::Ping => {
                        if send_stratum_msg(&mut writer, &StratumMsg::Pong).await.is_err() {
                            break;
                        }
                    }
                    StratumMsg::SubmitShare { job_id, nonce } => {
                        if *shut_rx.borrow() || !shared.pool_ready.load(Ordering::SeqCst) {
                            session.record(false);
                            let _ = send_stratum_msg(&mut writer, &StratumMsg::ShareAck {
                                job_id,
                                nonce,
                                accepted: false,
                                is_block: false,
                                new_share_target_hex: None,
                                reason: Some("pool_shutting_down".into()),
                            }).await;
                            break;
                        }
                        let Some(issued) = active_jobs.get(&job_id).cloned() else {
                            session.record(false);
                            let _ = send_stratum_msg(&mut writer, &StratumMsg::ShareAck {
                                job_id,
                                nonce,
                                accepted: false,
                                is_block: false,
                                new_share_target_hex: None,
                                reason: Some("stale_or_unknown_job".into()),
                            }).await;
                            continue;
                        };
                        let now_u = unix_now();
                        if now_u > issued.expires_at_unix {
                            session.record(false);
                            let _ = send_stratum_msg(&mut writer, &StratumMsg::ShareAck {
                                job_id,
                                nonce,
                                accepted: false,
                                is_block: false,
                                new_share_target_hex: None,
                                reason: Some("job_expired".into()),
                            }).await;
                            continue;
                        }
                        if nonce < issued.nonce_start
                            || nonce >= issued.nonce_start.saturating_add(issued.nonce_count)
                        {
                            session.record(false);
                            let _ = send_stratum_msg(&mut writer, &StratumMsg::ShareAck {
                                job_id,
                                nonce,
                                accepted: false,
                                is_block: false,
                                new_share_target_hex: None,
                                reason: Some("nonce_out_of_range".into()),
                            }).await;
                            continue;
                        }

                        let mut cand_hdr = issued.tpl.block.header;
                        cand_hdr.nonce = nonce;
                        // O18: validate against the job's IMMUTABLE share_target!
                        let st = issued.share_target;
                        let main_t = issued.tpl.expected_target;
                        let pow_limit = shared.manifest.pow_limit;

                        let precheck = shared
                            .p2pool
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .precheck_share(&cand_hdr, st, main_t, pow_limit, &source_key, now_u);
                        if let Err(e) = precheck {
                            session.record(false);
                            let _ = send_stratum_msg(&mut writer, &StratumMsg::ShareAck {
                                job_id,
                                nonce,
                                accepted: false,
                                is_block: false,
                                new_share_target_hex: None,
                                reason: Some(e.to_string()),
                            }).await;
                            continue;
                        }

                        let scratch_arc = Arc::clone(&shared.pool_scratch);
                        let eval_res = tokio::task::spawn_blocking(move || {
                            let mut sc = scratch_arc.lock().unwrap_or_else(|e| e.into_inner());
                            evaluate_consensus_header_pow(&cand_hdr, &main_t, &pow_limit, &mut sc)
                        })
                        .await;
                        let Ok(Ok(ev)) = eval_res else {
                            session.record(false);
                            let _ = send_stratum_msg(&mut writer, &StratumMsg::ShareAck {
                                job_id,
                                nonce,
                                accepted: false,
                                is_block: false,
                                new_share_target_hex: None,
                                reason: Some("pow_eval_failed".into()),
                            }).await;
                            continue;
                        };

                        // Stage privately. A failed write must not evict an older paid share or
                        // let a concurrent template include unacknowledged work.
                        let guard = shared.share_commit.lock().await;
                        if !shared.pool_ready.load(Ordering::SeqCst) {
                            return Err("pool is draining".into());
                        }
                        if issued.tpl.mining_epoch != shared.node.current_mining_epoch() || unix_now() > issued.expires_at_unix {
                            drop(guard);
                            session.record(false);
                            send_stratum_msg(&mut writer, &StratumMsg::ShareAck { job_id, nonce, accepted:false, is_block:false,
                                new_share_target_hex:None, reason:Some("stale_after_verification".into()) }).await?;
                            continue;
                        }
                        let mut staged = shared.p2pool.lock().unwrap_or_else(|e| e.into_inner()).clone();
                        let admit_res = staged.admit_verified_share(
                            &cand_hdr, payout_owner, st, main_t, pow_limit, now_u, &ev,
                        );
                        match admit_res {
                            Ok(ShareAdmitResult::Accepted { is_main_block, .. }) => {
                                if shared.persist_tx.is_some() {
                                    let snapshot = staged.export_state(shared.manifest.chain_id, shared.manifest.genesis_id);
                                    if shared.persist_state_if_configured(snapshot).await.is_err() {
                                        shared.pool_ready.store(false, Ordering::SeqCst);
                                        return Err("share persistence unavailable, pool stopped".into());
                                    }
                                }
                                shared.p2pool.lock().unwrap_or_else(|e| e.into_inner()).publish_accounting(staged);
                                drop(guard);
                                let mut committed = false;
                                if is_main_block {
                                    let mut blk = (*issued.tpl.block).clone();
                                    blk.header.nonce = nonce;
                                    committed = shared
                                        .node
                                        .commit_mined_block_direct(
                                            blk,
                                            issued.tpl.mining_epoch,
                                            issued.expires_at_unix,
                                        )
                                        .await
                                        .unwrap_or(false);
                                }
                                let new_t = vardiff.record_share(
                                    Instant::now(),
                                    main_t,
                                    shared.cfg.p2pool.min_share_target,
                                );
                                session.record(true);
                                let _ = send_stratum_msg(&mut writer, &StratumMsg::ShareAck {
                                    job_id,
                                    nonce,
                                    accepted: true,
                                    is_block: committed,
                                    new_share_target_hex: new_t.map(|t| hex::encode(t.0)),
                                    reason: None,
                                }).await;
                                // O18: issue a fresh job carrying the new immutable target boundary.
                                if let Some(next_target) = new_t {
                                    let (next_rec, next_msg) = make_issued_job(
                                        &issued.tpl,
                                        next_target,
                                        shared.cfg.nonce_span,
                                        false,
                                    );
                                    if let StratumMsg::NewJob { ref job_id, .. } = next_msg {
                                        active_jobs.retain(|_, j| j.expires_at_unix >= unix_now() && j.tpl.mining_epoch == shared.node.current_mining_epoch());
                                        if active_jobs.len() >= 128 {
                                            if let Some(old) = active_jobs.iter().min_by_key(|(_, j)| j.expires_at_unix).map(|(k, _)| k.clone()) {
                                                active_jobs.remove(&old);
                                            }
                                        }
                                        active_jobs.insert(job_id.clone(), next_rec);
                                    }
                                    let _ = send_stratum_msg(&mut writer, &next_msg).await;
                                }
                            }
                            Err(e) => {
                                session.record(false);
                                let _ = send_stratum_msg(&mut writer, &StratumMsg::ShareAck {
                                    job_id,
                                    nonce,
                                    accepted: false,
                                    is_block: false,
                                    new_share_target_hex: None,
                                    reason: Some(e.to_string()),
                                }).await;
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    Ok(())
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StratumClientStats {
    pub attempts: u64,
    pub shares_submitted: u64,
    pub shares_accepted: u64,
    pub shares_rejected: u64,
    pub shares_unresolved: u64,
    pub blocks_found: u64,
    pub jobs_received: u64,
}

#[derive(Clone, Debug)]
struct ClientJob {
    job_id: String,
    header: BlockHeader,
    network_target: Target256,
    share_target: Target256,
    nonce_start: u64,
    nonce_count: u64,
    expires_at_unix: u64,
}

/// Runs a PQ TLS 1.3 Stratum v3 miner client until `stop` becomes `true`.
pub async fn run_stratum_miner(
    server_addr: SocketAddr,
    payout_owner: Hash384,
    worker_name: String,
    threads: usize,
    cpu_duty_pct: u8,
    stop: Arc<AtomicBool>,
) -> Result<StratumClientStats, String> {
    run_stratum_miner_with_policy(
        server_addr,
        payout_owner,
        worker_name,
        threads,
        cpu_duty_pct,
        stop,
        PeerAuthPolicy::default(),
    )
    .await
}

pub async fn run_stratum_miner_with_policy(
    server_addr: SocketAddr,
    payout_owner: Hash384,
    worker_name: String,
    threads: usize,
    cpu_duty_pct: u8,
    stop: Arc<AtomicBool>,
    peer_policy: PeerAuthPolicy,
) -> Result<StratumClientStats, String> {
    run_observed_miner(
        server_addr,
        payout_owner,
        worker_name,
        threads,
        cpu_duty_pct,
        stop,
        peer_policy,
        Arc::new(Mutex::new(StratumClientStats::default())),
        WorkerProfile::Standard,
    )
    .await
}

/// A fresh review belongs to one pinned connection. No wallet information is requested.
#[derive(Default)]
pub struct PoolReview {
    pending: Mutex<Option<(String, Hash384, oneshot::Sender<()>)>>,
}

impl PoolReview {
    pub fn pending(&self) -> Option<(String, Hash384)> {
        self.pending.lock().ok()?.as_ref().and_then(|(id, owner, tx)| {
            (!tx.is_closed()).then(|| (id.clone(), *owner))
        })
    }

    pub fn approve(&self, id: &str) -> Result<(), String> {
        let mut lock = self.pending.lock().map_err(|_| "review unavailable")?;
        if !lock.as_ref().is_some_and(|v| v.0 == id) {
            return Err("stale or missing pool review".into());
        }
        let (_, _, tx) = lock.take().ok_or("missing pool review")?;
        tx.send(()).map_err(|_| "pool review expired".into())
    }

    async fn wait(&self, owner: Hash384) -> Result<(), String> {
        let (tx, rx) = oneshot::channel();
        {
            let mut lock = self.pending.lock().map_err(|_| "review unavailable")?;
            if lock.is_some() {
                return Err("pool review already requested".into());
            }
            *lock = Some((random_hex_id(), owner, tx));
        }
        tokio::time::timeout(Duration::from_secs(60), rx)
            .await
            .map_err(|_| "pool review timed out")?
            .map_err(|_| "pool review cancelled".to_string())
    }
}

pub enum PoolConsent {
    Expected(Hash384),
    Interactive(Arc<PoolReview>),
}

async fn wait_for_stop(stop: &AtomicBool) {
    while !stop.load(Ordering::SeqCst) {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[allow(clippy::too_many_arguments)]
pub async fn run_observed_miner(
    server_addr: SocketAddr,
    payout_owner: Hash384,
    worker_name: String,
    threads: usize,
    cpu_duty_pct: u8,
    stop: Arc<AtomicBool>,
    peer_policy: PeerAuthPolicy,
    reader_stats: Arc<Mutex<StratumClientStats>>,
    profile: WorkerProfile,
) -> Result<StratumClientStats, String> {
    // Callers without an interactive review can only accept their own fallback.
    run_reviewed_miner(
        server_addr, payout_owner, worker_name, threads, cpu_duty_pct, stop, peer_policy,
        reader_stats, profile, PoolConsent::Expected(payout_owner),
    ).await
}

#[allow(clippy::too_many_arguments)]
pub async fn run_reviewed_miner(
    server_addr: SocketAddr,
    payout_owner: Hash384,
    worker_name: String,
    threads: usize,
    cpu_duty_pct: u8,
    stop: Arc<AtomicBool>,
    peer_policy: PeerAuthPolicy,
    reader_stats: Arc<Mutex<StratumClientStats>>,
    profile: WorkerProfile,
    consent: PoolConsent,
) -> Result<StratumClientStats, String> {
    let manifest = ChainManifest::active_network();
    let connect = async {
        if peer_policy.expected_peer_id.is_none() {
            return Err("pool ID pin is required".into());
        }
        let stream = tokio::time::timeout(Duration::from_secs(8), TcpStream::connect(server_addr))
            .await
            .map_err(|_| "pool connection timed out".to_string())?
            .map_err(|e| format!("connect stratum {server_addr}: {e}"))?;
        let id =
            NodeIdentity::generate().map_err(|e| format!("stratum identity generate failed: {e}"))?;
        let bind = TransportBindContext::stratum_with_genesis(
            STRATUM_PROTOCOL_VERSION,
            manifest.chain_id,
            manifest.genesis_id,
        );
        let transport = PqTlsTransport::connect_with_policy(stream, &id, &bind, peer_policy)
            .await
            .map_err(|e| format!("PQ TLS stratum handshake failed: {e}"))?;
        let (mut reader, mut writer) = transport.into_split();

        send_stratum_msg(
            &mut writer,
            &StratumMsg::Subscribe {
                worker_name,
                payout_owner_hex: payout_owner.to_hex(),
                protocol_version: STRATUM_PROTOCOL_VERSION,
                profile,
            },
        )
        .await?;

        let sub_raw = reader
            .recv_app_frame(MAX_STRATUM_MSG_BYTES, Duration::from_secs(15))
            .await
            .map_err(|e| e.to_string())?;
        let sub_ack: StratumMsg = serde_json::from_slice(&sub_raw).map_err(|e| e.to_string())?;
        // O18: verify advertised chain_id matches expected network BEFORE starting any worker.
        let fallback = match sub_ack {
            StratumMsg::Subscribed {
                chain_id_hex,
                profile: selected,
                fee_bps,
                min_payout,
                fallback_owner_hex,
                ..
            } => {
                if selected != profile
                    || fee_bps != 0
                    || min_payout != 0
                {
                    return Err("unexpected pool terms".into());
                }
                if chain_id_hex != manifest.chain_id.to_hex() {
                    return Err(format!(
                        "pool chain_id mismatch: got {chain_id_hex}, expected {}",
                        manifest.chain_id.to_hex()
                    ));
                }
                let fallback = Hash384::from_hex(&fallback_owner_hex).map_err(|_| "invalid pool fallback")?;
                if fallback == Hash384::ZERO || fallback.to_hex() != fallback_owner_hex {
                    return Err("invalid pool fallback address".into());
                }
                fallback
            }
            _ => return Err("expected a pool subscription response".into()),
        };
        match consent {
            PoolConsent::Expected(expected) if expected != fallback => {
                return Err("operator fallback does not match approved address".into())
            }
            PoolConsent::Interactive(review) => review.wait(fallback).await?,
            _ => {}
        }
        Ok::<_, String>((reader, writer))
    };
    // Cancel dialing, authentication and review without allocating worker memory.
    let (mut reader, mut writer) = tokio::select! {
        biased;
        _ = wait_for_stop(&stop) => return Ok(StratumClientStats::default()),
        result = connect => result?,
    };

    let worker_threads = threads.clamp(1, 64);
    let duty = cpu_duty_pct.clamp(10, 100);
    let mut scratches: Vec<ConsensusPowScratch> = Vec::new();
    for _ in 0..worker_threads {
        if stop.load(Ordering::SeqCst) {
            return Ok(StratumClientStats::default());
        }
        match ConsensusPowScratch::try_new_pilot() {
            Ok(sc) => scratches.push(sc),
            Err(_e) if !scratches.is_empty() => break,
            Err(e) => return Err(format!("128 MiB scratch alloc failed: {e}")),
        }
    }

    let mut stats = StratumClientStats::default();
    let active_job: Arc<Mutex<Option<ClientJob>>> = Arc::new(Mutex::new(None));
    let job_cancel = Arc::new(AtomicBool::new(false));
    let (share_tx, mut share_rx) = mpsc::channel::<(String, u64)>(64);

    let reader_stop = Arc::clone(&stop);
    let reader_job = Arc::clone(&active_job);
    let reader_cancel = Arc::clone(&job_cancel);
    let reader_stats_c = Arc::clone(&reader_stats);

    let pending = Arc::new(Mutex::new(std::collections::HashSet::new()));
    let receipts = pending.clone();
    let reader_task = tokio::spawn(async move {
        let mut jobs = VecDeque::<String>::new();
        while !reader_stop.load(Ordering::Relaxed) {
            let Ok(raw) = reader
                .recv_app_frame(MAX_STRATUM_MSG_BYTES, WORKER_READ_TIMEOUT)
                .await
            else {
                reader_stop.store(true, Ordering::SeqCst);
                reader_cancel.store(true, Ordering::SeqCst);
                break;
            };
            let Ok(msg) = serde_json::from_slice::<StratumMsg>(&raw) else {
                continue;
            };
            match msg {
                StratumMsg::NewJob {
                    job_id,
                    header_hex,
                    height,
                    network_target_hex,
                    share_target_hex,
                    nonce_start,
                    nonce_count,
                    clean_jobs,
                    expires_at_unix,
                    ..
                } => {
                    let (Ok(hb), Ok(ntb), Ok(stb)) = (
                        hex::decode(&header_hex),
                        hex::decode(&network_target_hex),
                        hex::decode(&share_target_hex),
                    ) else {
                        continue;
                    };
                    let (Ok(header), Ok(nt_arr), Ok(st_arr)) = (
                        BlockHeader::decode(&hb),
                        <[u8; 32]>::try_from(ntb),
                        <[u8; 32]>::try_from(stb),
                    ) else {
                        continue;
                    };
                    if header.chain_id != manifest.chain_id
                        || header.height != height
                        || header.target.0 != nt_arr
                        || !header.target.is_valid_within(&Target256::POW_LIMIT)
                        || !Target256(st_arr).is_valid_within(&Target256::POW_LIMIT)
                        || st_arr < nt_arr
                        || nonce_count == 0
                        || nonce_start.checked_add(nonce_count).is_none()
                        || job_id.is_empty()
                        || job_id.len() > 128
                        || jobs.contains(&job_id)
                        || expires_at_unix <= unix_now()
                        || expires_at_unix > unix_now().saturating_add(300)
                    {
                        reader_stop.store(true, Ordering::SeqCst);
                        break;
                    }
                    if jobs.len() == 64 {
                        jobs.pop_front();
                    }
                    jobs.push_back(job_id.clone());
                    let cj = ClientJob {
                        job_id,
                        header,
                        network_target: Target256(nt_arr),
                        share_target: Target256(st_arr),
                        nonce_start,
                        nonce_count,
                        expires_at_unix,
                    };
                    *reader_job.lock().unwrap_or_else(|e| e.into_inner()) = Some(cj);
                    reader_stats_c
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .jobs_received += 1;
                    if clean_jobs {
                        reader_cancel.store(true, Ordering::SeqCst);
                    }
                }
                StratumMsg::ShareAck {
                    job_id,
                    nonce,
                    accepted,
                    is_block,
                    new_share_target_hex: _,
                    ..
                } => {
                    if !receipts
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .remove(&(job_id, nonce))
                    {
                        continue;
                    }
                    let mut st = reader_stats_c.lock().unwrap_or_else(|e| e.into_inner());
                    st.shares_unresolved = st.shares_unresolved.saturating_sub(1);
                    if accepted {
                        st.shares_accepted += 1;
                    } else {
                        st.shares_rejected += 1;
                    }
                    if accepted && is_block {
                        st.blocks_found += 1;
                    }
                    drop(st);
                    // A changed target applies exclusively to the following NewJob.
                }
                _ => {}
            }
        }
    });

    let writer_stop = Arc::clone(&stop);
    let writer_stats = reader_stats.clone();
    let writer_task = tokio::spawn(async move {
        let mut submitted = 0u64;
        while !writer_stop.load(Ordering::Relaxed) {
            tokio::select! {
                item = share_rx.recv() => {
                    let Some((job_id, nonce)) = item else { break; };
                    {
                        let mut set = pending.lock().unwrap_or_else(|e| e.into_inner());
                        if set.len() >= 128 { writer_stop.store(true, Ordering::SeqCst); break; }
                        if !set.insert((job_id.clone(), nonce)) { continue; }
                    }
                    submitted += 1;
                    {
                        let mut st = writer_stats.lock().unwrap_or_else(|e| e.into_inner());
                        st.shares_submitted = submitted;
                        st.shares_unresolved += 1;
                    }
                    let message = StratumMsg::SubmitShare { job_id, nonce };
                    let result = tokio::select! {
                        _ = wait_for_stop(&writer_stop) => break,
                        result = send_stratum_msg(&mut writer, &message) => result,
                    };
                    if result.is_err() {
                        writer_stop.store(true, Ordering::SeqCst);
                        break;
                    }
                }
                _ = tokio::time::sleep(Duration::from_millis(100)) => {}
            }
        }
        submitted
    });

    let mut cur_job_id = String::new();
    let mut next_nonce = 0u64;
    while !stop.load(Ordering::Relaxed) {
        let job_opt = active_job.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let Some(job) = job_opt else {
            tokio::time::sleep(Duration::from_millis(50)).await;
            continue;
        };
        if job.job_id != cur_job_id {
            cur_job_id = job.job_id.clone();
            next_nonce = job.nonce_start;
            job_cancel.store(false, Ordering::SeqCst);
        }
        let job_end = job.nonce_start.saturating_add(job.nonce_count);
        if next_nonce >= job_end || unix_now() > job.expires_at_unix {
            tokio::time::sleep(Duration::from_millis(50)).await;
            continue;
        }

        let batch_stop = Arc::clone(&stop);
        let batch_cancel = Arc::clone(&job_cancel);
        let batch_tx = share_tx.clone();
        let batch_job = job.clone();
        let mut sc_vec = std::mem::take(&mut scratches);
        let batch_stats = Arc::clone(&reader_stats);
        let join_res = tokio::task::spawn_blocking(move || {
            let next_atomic = AtomicU64::new(next_nonce);
            let deadline = Instant::now() + Duration::from_millis(500);
            std::thread::scope(|scope| {
                for sc in sc_vec.iter_mut() {
                    let s_stop = &batch_stop;
                    let s_cancel = &batch_cancel;
                    let s_stats = &batch_stats;
                    let s_next = &next_atomic;
                    let s_tx = &batch_tx;
                    let s_job = &batch_job;
                    scope.spawn(move || {
                        let mut hdr = s_job.header;
                        while !s_stop.load(Ordering::Relaxed)
                            && !s_cancel.load(Ordering::Relaxed)
                            && Instant::now() < deadline
                            && unix_now() <= s_job.expires_at_unix
                        {
                            let n = s_next.fetch_add(1, Ordering::Relaxed);
                            if n >= job_end {
                                break;
                            }
                            let t0 = Instant::now();
                            hdr.nonce = n;
                            if let Ok(ev) = evaluate_consensus_header_pow(
                                &hdr,
                                &s_job.network_target,
                                &Target256::POW_LIMIT,
                                sc,
                            ) {
                                s_stats.lock().unwrap_or_else(|e| e.into_inner()).attempts += 1;
                                if ev.accepted || s_job.share_target.accepts_digest(&ev.digest) {
                                    let _ = s_tx.try_send((s_job.job_id.clone(), n));
                                    if ev.accepted {
                                        s_cancel.store(true, Ordering::SeqCst);
                                        break;
                                    }
                                }
                            }
                            if duty < 100 {
                                let rest = t0
                                    .elapsed()
                                    .mul_f64(f64::from(100 - duty) / f64::from(duty));
                                let idle = Instant::now();
                                while !s_stop.load(Ordering::Relaxed) && idle.elapsed() < rest {
                                    std::thread::sleep(
                                        rest.saturating_sub(idle.elapsed())
                                            .min(Duration::from_millis(50)),
                                    );
                                }
                            }
                        }
                    });
                }
            });
            (sc_vec, next_atomic.load(Ordering::Relaxed).min(job_end))
        })
        .await;

        match join_res {
            Ok((returned, consumed)) => {
                scratches = returned;
                next_nonce = consumed;
            }
            Err(e) => return Err(format!("stratum worker join error: {e}")),
        }
    }

    drop(share_tx);
    reader_task.abort();
    let submitted = writer_task.await.unwrap_or(0);
    let rs = reader_stats
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let resolved = rs.shares_accepted.saturating_add(rs.shares_rejected);
    stats.attempts = rs.attempts;
    stats.shares_submitted = submitted;
    stats.shares_accepted = rs.shares_accepted;
    stats.shares_rejected = rs.shares_rejected;
    stats.shares_unresolved = submitted.saturating_sub(resolved);
    stats.blocks_found = rs.blocks_found;
    stats.jobs_received = rs.jobs_received;
    Ok(stats)
}
