//! Encrypted Noise_XX Stratum v2 + VarDiff server and client backed by `P2PoolEngine`.
//!
//! Security & scalability guarantees:
//! - Encrypted end-to-end with `Noise_XX_25519_ChaChaPoly_SHA256` from `upow-net`.
//! - Full-duplex `NoiseReader` / `NoiseWriter` split so instant `NewJob { clean_jobs: true }`
//!   push notifications never cancel an in-flight `recv_app_frame`.
//! - Single shared `Arc<Block>` template per epoch across all connected workers (`<= max_workers`),
//!   assigning disjoint nonce spans from a single randomized `AtomicU64` cursor with wrap guard.
//! - Dedicated single `128 MiB` `ConsensusPowScratch` pool verifier (never blocks sync PoW worker
//!   and never holds `P2PoolEngine` mutex while executing Argon2d).
//! - Automatic per-worker `VarDiff` scaling using overflow-safe `U512` arithmetic.

use std::collections::VecDeque;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rand::RngCore;
use serde::{Deserialize, Serialize};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{watch, Semaphore};
use upow_consensus::ChainManifest;
use upow_net::{NodeIdentity, NoiseTransport, MAX_APP_FRAME_BYTES};
use upow_pow::{evaluate_consensus_header_pow, ConsensusPowScratch};
use upow_primitives::{Block, BlockHeader, Hash384, Target256, U512};

use crate::node::NodeHandle;
use crate::p2pool::{clamp_target_between, P2PoolConfig, P2PoolEngine, P2PoolStats, ShareAdmitResult};

pub const STRATUM_PROTOCOL_VERSION: u16 = 2;
const MAX_STRATUM_MSG_BYTES: usize = 32 * 1024;
const WORKER_READ_TIMEOUT: Duration = Duration::from_secs(120);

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
}

impl StratumServerConfig {
    pub fn devnet_default(bind_addr: SocketAddr, fallback_payout_owner: Hash384) -> Self {
        Self {
            bind_addr,
            fallback_payout_owner,
            target_share_time_secs: 30,
            nonce_span: 100_000,
            job_lease_secs: 90,
            max_workers: 256,
            p2pool: P2PoolConfig::default(),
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
    },
    Subscribed {
        session_id: String,
        chain_id_hex: String,
        initial_share_target_hex: String,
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
            // Too fast -> halve target (2x harder)
            scale_target(self.share_target, 1, 2, min_network_target, max_share_target)
        } else if avg > goal * 2.0 {
            // Too slow -> double target (2x easier)
            scale_target(self.share_target, 2, 1, min_network_target, max_share_target)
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

struct PoolShared {
    node: NodeHandle,
    cfg: StratumServerConfig,
    manifest: ChainManifest,
    p2pool: Mutex<P2PoolEngine>,
    pool_scratch: Arc<Mutex<ConsensusPowScratch>>,
    template: Mutex<Option<Arc<SharedEpochTemplate>>>,
    job_watch: watch::Sender<u64>,
    worker_count: AtomicUsize,
}

async fn rebuild_shared_template(shared: &Arc<PoolShared>) -> Result<Arc<SharedEpochTemplate>, String> {
    let payouts = {
        let eng = shared.p2pool.lock().unwrap_or_else(|e| e.into_inner());
        eng.pplns_weight_pairs(shared.cfg.fallback_payout_owner)
    };
    let epoch = shared.node.current_mining_epoch();
    let (blk, exp_target, _tx_count, _fees) = shared
        .node
        .build_mining_template_with_payouts_cmd(payouts)
        .await
        .map_err(|e| e.to_string())?;
    let tpl = Arc::new(SharedEpochTemplate {
        job_id: random_hex_id(),
        block: Arc::new(blk),
        expected_target: exp_target,
        mining_epoch: epoch,
        expires_at_unix: unix_now().saturating_add(shared.cfg.job_lease_secs.max(10)),
        nonce_cursor: AtomicU64::new(rand::rngs::OsRng.next_u64()),
    });
    *shared.template.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::clone(&tpl));
    let _ = shared.job_watch.send(epoch.wrapping_add(1));
    Ok(tpl)
}

pub struct RunningStratumServer {
    bind_addr: SocketAddr,
    shared: Arc<PoolShared>,
    accept_task: tokio::task::JoinHandle<()>,
    epoch_task: tokio::task::JoinHandle<()>,
}

impl RunningStratumServer {
    pub fn bind_addr(&self) -> SocketAddr {
        self.bind_addr
    }

    pub fn stats(&self) -> P2PoolStats {
        self.shared
            .p2pool
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .stats()
    }

    pub fn worker_count(&self) -> usize {
        self.shared.worker_count.load(Ordering::Relaxed)
    }

    pub async fn shutdown(self) {
        self.accept_task.abort();
        self.epoch_task.abort();
        let _ = self.accept_task.await;
        let _ = self.epoch_task.await;
    }
}

pub async fn start_stratum_server(
    node: NodeHandle,
    cfg: StratumServerConfig,
) -> Result<RunningStratumServer, String> {
    let listener = TcpListener::bind(cfg.bind_addr)
        .await
        .map_err(|e| format!("stratum bind {}: {e}", cfg.bind_addr))?;
    let local_addr = listener.local_addr().map_err(|e| e.to_string())?;
    let scratch = ConsensusPowScratch::try_new_devnet()
        .map_err(|e| format!("pool 128 MiB scratch alloc failed: {e}"))?;
    let identity = Arc::new(
        NodeIdentity::generate().map_err(|e| format!("noise identity generate failed: {e}"))?,
    );
    let (job_watch, _) = watch::channel(0u64);
    let max_workers = cfg.max_workers.clamp(1, 2_048);

    let shared = Arc::new(PoolShared {
        node: node.clone(),
        manifest: ChainManifest::devnet_08_a(),
        p2pool: Mutex::new(P2PoolEngine::new(cfg.p2pool.clone())),
        pool_scratch: Arc::new(Mutex::new(scratch)),
        template: Mutex::new(None),
        job_watch,
        worker_count: AtomicUsize::new(0),
        cfg,
    });

    // Build initial template immediately if node is ready (retry cleanly on epoch ticks otherwise).
    let _ = rebuild_shared_template(&shared).await;

    let epoch_shared = Arc::clone(&shared);
    let epoch_task = tokio::spawn(async move {
        let mut rx = epoch_shared.node.subscribe_mining_epoch();
        let mut last_epoch = *rx.borrow();
        loop {
            tokio::select! {
                changed = rx.changed() => {
                    if changed.is_err() {
                        break;
                    }
                    let cur = *rx.borrow();
                    if cur != last_epoch {
                        last_epoch = cur;
                        let _ = rebuild_shared_template(&epoch_shared).await;
                    }
                }
                _ = tokio::time::sleep(Duration::from_secs(30)) => {
                    let _ = rebuild_shared_template(&epoch_shared).await;
                }
            }
        }
    });

    let accept_shared = Arc::clone(&shared);
    let sem = Arc::new(Semaphore::new(max_workers));
    let accept_task = tokio::spawn(async move {
        loop {
            let Ok((stream, peer_addr)) = listener.accept().await else {
                tokio::time::sleep(Duration::from_millis(50)).await;
                continue;
            };
            let Ok(permit) = Arc::clone(&sem).try_acquire_owned() else {
                drop(stream);
                continue;
            };
            let sh = Arc::clone(&accept_shared);
            let id = Arc::clone(&identity);
            tokio::spawn(async move {
                let _permit = permit;
                sh.worker_count.fetch_add(1, Ordering::Relaxed);
                let _ = handle_worker_conn(stream, peer_addr, sh.clone(), id).await;
                sh.worker_count.fetch_sub(1, Ordering::Relaxed);
            });
        }
    });

    Ok(RunningStratumServer {
        bind_addr: local_addr,
        shared,
        accept_task,
        epoch_task,
    })
}

async fn send_stratum_msg(
    writer: &mut upow_net::NoiseWriter,
    msg: &StratumMsg,
) -> Result<(), String> {
    let bytes = serde_json::to_vec(msg).map_err(|e| e.to_string())?;
    if bytes.len() > MAX_APP_FRAME_BYTES {
        return Err("stratum message oversized".into());
    }
    writer.send_app_frame(&bytes).await.map_err(|e| e.to_string())
}

fn make_new_job_msg(
    tpl: &SharedEpochTemplate,
    share_target: Target256,
    nonce_span: u64,
    clean_jobs: bool,
) -> StratumMsg {
    let (nonce_start, nonce_count) = tpl.alloc_range(nonce_span);
    StratumMsg::NewJob {
        job_id: tpl.job_id.clone(),
        mining_epoch: tpl.mining_epoch,
        height: tpl.block.header.height,
        header_hex: hex::encode(tpl.block.header.encode()),
        network_target_hex: hex::encode(tpl.expected_target.0),
        share_target_hex: hex::encode(share_target.0),
        nonce_start,
        nonce_count,
        clean_jobs,
        expires_at_unix: tpl.expires_at_unix,
    }
}

async fn handle_worker_conn(
    stream: TcpStream,
    peer_addr: SocketAddr,
    shared: Arc<PoolShared>,
    identity: Arc<NodeIdentity>,
) -> Result<(), String> {
    let transport = NoiseTransport::accept(stream, &identity)
        .await
        .map_err(|e| e.to_string())?;
    let (mut reader, mut writer) = transport.into_split();

    // First frame MUST be Subscribe
    let first = reader
        .recv_app_frame(MAX_STRATUM_MSG_BYTES, Duration::from_secs(15))
        .await
        .map_err(|e| e.to_string())?;
    let sub_msg: StratumMsg = serde_json::from_slice(&first).map_err(|e| e.to_string())?;
    let (payout_owner, _worker_name) = match sub_msg {
        StratumMsg::Subscribe {
            worker_name,
            payout_owner_hex,
            protocol_version,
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
            (owner, worker_name)
        }
        _ => return Err("expected Subscribe".into()),
    };

    let session_id = random_hex_id();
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
        eng.expected_share_target(cur_tpl.expected_target)
    };
    let mut vardiff = VarDiffState::new(initial_share_target, shared.cfg.target_share_time_secs);

    send_stratum_msg(
        &mut writer,
        &StratumMsg::Subscribed {
            session_id: session_id.clone(),
            chain_id_hex: shared.manifest.chain_id.to_hex(),
            initial_share_target_hex: hex::encode(vardiff.share_target.0),
        },
    )
    .await?;

    let mut active_jobs: std::collections::HashMap<String, (Arc<SharedEpochTemplate>, u64, u64)> =
        std::collections::HashMap::new();
    let initial_job = make_new_job_msg(
        &cur_tpl,
        vardiff.share_target,
        shared.cfg.nonce_span,
        true,
    );
    if let StratumMsg::NewJob {
        nonce_start,
        nonce_count,
        ..
    } = &initial_job
    {
        active_jobs.insert(cur_tpl.job_id.clone(), (cur_tpl, *nonce_start, *nonce_count));
    }
    send_stratum_msg(&mut writer, &initial_job).await?;

    let mut job_rx = shared.job_watch.subscribe();
    let source_key = format!("{}:{}", peer_addr.ip(), session_id);

    loop {
        tokio::select! {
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
                    let msg = make_new_job_msg(&tpl, vardiff.share_target, shared.cfg.nonce_span, true);
                    if let StratumMsg::NewJob { nonce_start, nonce_count, .. } = &msg {
                        if active_jobs.len() >= 8 {
                            active_jobs.clear();
                        }
                        active_jobs.insert(tpl.job_id.clone(), (tpl, *nonce_start, *nonce_count));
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
                        let Some((tpl, n_start, n_count)) = active_jobs.get(&job_id).cloned() else {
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
                        if now_u > tpl.expires_at_unix {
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
                        if nonce < n_start || nonce >= n_start.saturating_add(n_count) {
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

                        let mut cand_hdr = tpl.block.header;
                        cand_hdr.nonce = nonce;
                        let st = vardiff.share_target;
                        let main_t = tpl.expected_target;
                        let pow_limit = shared.manifest.pow_limit;

                        // Cheap precheck under lock, then RELEASE lock before 128 MiB Argon2d!
                        let precheck = shared
                            .p2pool
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .precheck_share(&cand_hdr, st, main_t, pow_limit, &source_key, now_u);
                        if let Err(e) = precheck {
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

                        let admit_res = shared
                            .p2pool
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .admit_verified_share(
                                &cand_hdr,
                                payout_owner,
                                st,
                                main_t,
                                pow_limit,
                                now_u,
                                &ev,
                            );

                        match admit_res {
                            Ok(ShareAdmitResult::Accepted { is_main_block, .. }) => {
                                let mut committed = false;
                                if is_main_block {
                                    let mut blk = (*tpl.block).clone();
                                    blk.header.nonce = nonce;
                                    committed = shared
                                        .node
                                        .commit_mined_block_direct(
                                            blk,
                                            tpl.mining_epoch,
                                            tpl.expires_at_unix,
                                        )
                                        .await
                                        .unwrap_or(false);
                                }
                                let new_t = vardiff
                                    .record_share(
                                        Instant::now(),
                                        main_t,
                                        shared.cfg.p2pool.min_share_target,
                                    )
                                    .map(|t| hex::encode(t.0));
                                let _ = send_stratum_msg(&mut writer, &StratumMsg::ShareAck {
                                    job_id,
                                    nonce,
                                    accepted: true,
                                    is_block: committed,
                                    new_share_target_hex: new_t,
                                    reason: None,
                                }).await;
                            }
                            Err(e) => {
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
    pub shares_submitted: u64,
    pub shares_accepted: u64,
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

/// Runs an encrypted Noise_XX Stratum v2 miner client until `stop` becomes `true`.
pub async fn run_stratum_miner(
    server_addr: SocketAddr,
    payout_owner: Hash384,
    worker_name: String,
    threads: usize,
    cpu_duty_pct: u8,
    stop: Arc<AtomicBool>,
) -> Result<StratumClientStats, String> {
    let stream = TcpStream::connect(server_addr)
        .await
        .map_err(|e| format!("connect stratum {server_addr}: {e}"))?;
    let id =
        NodeIdentity::generate().map_err(|e| format!("noise identity generate failed: {e}"))?;
    let transport = NoiseTransport::connect(stream, &id)
        .await
        .map_err(|e| format!("noise handshake failed: {e}"))?;
    let (mut reader, mut writer) = transport.into_split();

    send_stratum_msg(
        &mut writer,
        &StratumMsg::Subscribe {
            worker_name,
            payout_owner_hex: payout_owner.to_hex(),
            protocol_version: STRATUM_PROTOCOL_VERSION,
        },
    )
    .await?;

    let sub_raw = reader
        .recv_app_frame(MAX_STRATUM_MSG_BYTES, Duration::from_secs(15))
        .await
        .map_err(|e| e.to_string())?;
    let sub_ack: StratumMsg = serde_json::from_slice(&sub_raw).map_err(|e| e.to_string())?;
    if !matches!(sub_ack, StratumMsg::Subscribed { .. }) {
        return Err(format!("expected Subscribed, got {sub_ack:?}"));
    }

    let worker_threads = threads.clamp(1, 64);
    let duty = cpu_duty_pct.clamp(10, 100);
    let mut scratches: Vec<ConsensusPowScratch> = Vec::new();
    for _ in 0..worker_threads {
        match ConsensusPowScratch::try_new_devnet() {
            Ok(sc) => scratches.push(sc),
            Err(_e) if !scratches.is_empty() => break,
            Err(e) => return Err(format!("128 MiB scratch alloc failed: {e}")),
        }
    }

    let mut stats = StratumClientStats::default();
    let active_job: Arc<Mutex<Option<ClientJob>>> = Arc::new(Mutex::new(None));
    let job_cancel = Arc::new(AtomicBool::new(false));
    let (share_tx, mut share_rx) = tokio::sync::mpsc::channel::<(String, u64)>(64);

    let reader_stop = Arc::clone(&stop);
    let reader_job = Arc::clone(&active_job);
    let reader_cancel = Arc::clone(&job_cancel);
    let reader_stats = Arc::new(Mutex::new(StratumClientStats::default()));
    let reader_stats_c = Arc::clone(&reader_stats);

    let reader_task = tokio::spawn(async move {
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
                    accepted, is_block, ..
                } => {
                    let mut st = reader_stats_c.lock().unwrap_or_else(|e| e.into_inner());
                    if accepted {
                        st.shares_accepted += 1;
                    }
                    if is_block {
                        st.blocks_found += 1;
                    }
                }
                _ => {}
            }
        }
    });

    let writer_stop = Arc::clone(&stop);
    let writer_task = tokio::spawn(async move {
        let mut submitted = 0u64;
        while !writer_stop.load(Ordering::Relaxed) {
            tokio::select! {
                item = share_rx.recv() => {
                    let Some((job_id, nonce)) = item else { break; };
                    submitted += 1;
                    if send_stratum_msg(&mut writer, &StratumMsg::SubmitShare { job_id, nonce }).await.is_err() {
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
        let join_res = tokio::task::spawn_blocking(move || {
            let next_atomic = AtomicU64::new(next_nonce);
            let deadline = Instant::now() + Duration::from_millis(500);
            std::thread::scope(|scope| {
                for sc in sc_vec.iter_mut() {
                    let s_stop = &batch_stop;
                    let s_cancel = &batch_cancel;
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
                                if ev.accepted || s_job.share_target.accepts_digest(&ev.digest) {
                                    let _ = s_tx.try_send((s_job.job_id.clone(), n));
                                    if ev.accepted {
                                        s_cancel.store(true, Ordering::SeqCst);
                                        break;
                                    }
                                }
                            }
                            if duty < 100 {
                                let w_ms = t0.elapsed().as_millis() as u64;
                                let s_ms = (w_ms.saturating_mul(u64::from(100 - duty))
                                    / u64::from(duty.max(1)))
                                .min(500);
                                if s_ms > 0 {
                                    std::thread::sleep(Duration::from_millis(s_ms));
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
    let rs = reader_stats.lock().unwrap_or_else(|e| e.into_inner()).clone();
    stats.shares_submitted = submitted;
    stats.shares_accepted = rs.shares_accepted;
    stats.blocks_found = rs.blocks_found;
    stats.jobs_received = rs.jobs_received;
    Ok(stats)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vardiff_tightens_on_fast_shares_and_loosens_on_slow_shares() {
        let max_t = Target256::POW_LIMIT;
        let mut min_b = [0u8; 32];
        min_b[0] = 0x00;
        min_b[1] = 0x0f;
        min_b[31] = 0xff;
        let min_t = Target256(min_b);

        let mut vd = VarDiffState::new(max_t, 20);
        let t0 = Instant::now();
        assert!(vd.record_share(t0, min_t, max_t).is_none());
        // 2 seconds < 10 seconds -> tighten (halve target)
        let harder = vd
            .record_share(t0 + Duration::from_secs(2), min_t, max_t)
            .expect("expected tighter share target");
        assert!(harder.0 < max_t.0);
        assert!(harder.0 >= min_t.0);

        // 60 seconds > 40 seconds -> loosen (double target back toward max_t)
        let easier = vd
            .record_share(t0 + Duration::from_secs(62), min_t, max_t)
            .expect("expected easier share target");
        assert!(easier.0 > harder.0);
        assert!(easier.0 <= max_t.0);
    }
}
