#![forbid(unsafe_code)]

//! Independent opt-in U-PoW miner daemon & `miner-ctrl-v1` IPC server (Phase 8.5B).
//!
//! Safety guarantees:
//! - Starts strictly in `MinerState::Idle`; NEVER auto-mines on startup.
//! - ZERO wallet secret keys or passphrases ever enter this crate/process; payout address is
//!   validated strictly as devnet Bech32m v1 (`udv1...`).
//! - Disconnecting a control client (`miner-ctrl-v1`) NEVER cancels an active session.
//! - Node IPC disconnect immediately cancels active work, transitions to `Paused` with
//!   `pause_reason = "node_disconnected"`, and waits for explicit user start/resume.
//! - `SingleScratch` (default `low1g`): 0 scratches in miner, single nonce slices via node IPC.
//! - `TwoScratch` (opt-in): fallibly allocates 1 `128 MiB` scratch in miner; node ALWAYS re-verifies.
//! - `MultiScratch` (desktop/power): fallibly allocates `N` `128 MiB` scratches across parallel
//!   OS worker threads (default `available_parallelism - 1`, clamped `1..=16`; explicit `1..=64`);
//!   node ALWAYS re-verifies every winning candidate.

pub mod remote;

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use tokio::sync::{Notify, Semaphore};
use upow_ipc::{
    connect, constant_time_eq_token, read_frame, write_frame, CandidateCommitStatus, IpcEnvelope,
    IpcErrorCode, IpcErrorPayload, IpcServerListener, MinerCtrlRequest, MinerCtrlResponse,
    MinerState, MinerTelemetry, MiningJobDto, MiningMode, NodeMinerRequest, NodeMinerResponse,
    CHANNEL_MINER_CTRL, CHANNEL_NODE_MINER, DEFAULT_IPC_TIMEOUT, MAX_IPC_CONCURRENT_CONNS,
};
pub use upow_pow::{evaluate_consensus_header_pow, ConsensusPowScratch};
use upow_primitives::{BlockHeader, Target256};
use upow_wallet::{decode_owner_address, AddressNetwork};

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

/// Keep one CPU and at least half the available memory for other work.
/// The one-worker minimum is still subject to fallible allocation.
fn auto_budget(cpus: usize, available_mib: u64) -> u16 {
    let by_cpu = cpus.saturating_sub(1).clamp(1, 16) as u16;
    let by_ram = (available_mib.saturating_sub(512).min(available_mib / 2) / 128).clamp(1, 16);
    by_cpu.min(by_ram as u16)
}

pub fn default_auto_threads() -> u16 {
    let cpus = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1);
    #[cfg(any(target_os = "windows", target_os = "linux"))]
    let mib = {
        let mut system = sysinfo::System::new();
        system.refresh_memory();
        let available = system.available_memory();
        #[cfg(target_os = "linux")]
        let available = system.cgroup_limits().map_or(available, |c| available.min(c.free_memory));
        available / (1024 * 1024)
    };
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    let mib = 0;
    auto_budget(cpus, mib)
}

#[test]
fn budget_accounts_for_cpu_and_memory() {
    assert_eq!(auto_budget(1, 8192), 1);
    assert_eq!(auto_budget(64, 0), 1);
    assert_eq!(auto_budget(64, 768), 2);
    assert_eq!(auto_budget(64, 2048), 8);
    assert_eq!(auto_budget(8, 8192), 7);
    assert_eq!(auto_budget(64, 8192), 16);
}

#[derive(Clone, Debug)]
pub struct MinerConfig {
    pub node_ipc_endpoint: String,
    pub node_ipc_token: String,
    pub control_ipc_endpoint: String,
    pub control_ipc_token: String,
    pub default_mode: MiningMode,
    pub default_cpu_duty_pct: u8,
    pub default_threads: Option<u16>,
    pub lease_secs: u64,
    pub nonce_span: u64,
}

struct SessionInner {
    state: MinerState,
    pause_reason: Option<String>,
    mode: MiningMode,
    requested_threads: Option<u16>,
    payout_address: Option<String>,
    payout_owner_hex: Option<String>,
    generation: u64,
    cpu_duty_pct: u8,
    attempts_total_live: Arc<AtomicU64>,
    session_attempts_live: Arc<AtomicU64>,
    cancel: Arc<AtomicBool>,
    session_started_at: Option<Instant>,
    job_id: Option<String>,
    job_started_at: Option<Instant>,
    found_blocks: u64,
    accepted_blocks: u64,
    rejected_candidates: u64,
    stale_jobs: u64,
    pow_queue_depth: usize,
    verify_wait_p95_ms: u64,
    node_connected: bool,
    active_height: u64,
    last_error: Option<String>,
    want_running: bool,
    want_shutdown: bool,
    scratch_count_miner: u32,
}

impl SessionInner {
    fn new(mode: MiningMode, cpu_duty_pct: u8, default_threads: Option<u16>) -> Self {
        Self {
            state: MinerState::Idle,
            pause_reason: None,
            mode,
            requested_threads: default_threads.filter(|&n| n > 0).map(|n| n.clamp(1, 64)),
            payout_address: None,
            payout_owner_hex: None,
            generation: 0,
            cpu_duty_pct: cpu_duty_pct.clamp(10, 100),
            attempts_total_live: Arc::new(AtomicU64::new(0)),
            session_attempts_live: Arc::new(AtomicU64::new(0)),
            cancel: Arc::new(AtomicBool::new(false)),
            session_started_at: None,
            job_id: None,
            job_started_at: None,
            found_blocks: 0,
            accepted_blocks: 0,
            rejected_candidates: 0,
            stale_jobs: 0,
            pow_queue_depth: 0,
            verify_wait_p95_ms: 0,
            node_connected: false,
            active_height: 0,
            last_error: None,
            want_running: false,
            want_shutdown: false,
            scratch_count_miner: 0,
        }
    }

    fn snapshot(&self) -> MinerTelemetry {
        let attempts_total = self.attempts_total_live.load(Ordering::Relaxed);
        let session_attempts = self.session_attempts_live.load(Ordering::Relaxed);
        let elapsed = self
            .session_started_at
            .map(|t| t.elapsed().as_secs_f64())
            .unwrap_or(0.0);
        let hps = if elapsed > 0.05 && self.state == MinerState::Running {
            session_attempts as f64 / elapsed
        } else {
            0.0
        };
        let job_age_ms = self
            .job_started_at
            .map(|t| t.elapsed().as_millis() as u64)
            .unwrap_or(0);
        let scratch_total = 1u32 + self.scratch_count_miner;
        let worker_threads = if self.state == MinerState::Running {
            if self.scratch_count_miner > 0 {
                self.scratch_count_miner
            } else {
                1
            }
        } else {
            0
        };
        MinerTelemetry {
            state: self.state,
            pause_reason: self.pause_reason.clone(),
            mode: self.mode,
            payout_address: self.payout_address.clone(),
            scratch_count_total: scratch_total,
            scratch_count_miner: self.scratch_count_miner,
            worker_threads,
            attempts_total,
            hashes_per_sec: (hps * 100.0).round() / 100.0,
            job_id: self.job_id.clone(),
            job_age_ms,
            found_blocks: self.found_blocks,
            accepted_blocks: self.accepted_blocks,
            rejected_candidates: self.rejected_candidates,
            stale_jobs: self.stale_jobs,
            pow_queue_depth: self.pow_queue_depth,
            verify_wait_p95_ms: self.verify_wait_p95_ms,
            cpu_duty_pct: self.cpu_duty_pct,
            memory_pressure: "unavailable".into(),
            thermal_status: "unavailable".into(),
            power_source: "unavailable".into(),
            node_connected: self.node_connected,
            active_height: self.active_height,
            last_error: self.last_error.clone(),
            updated_at_unix: unix_now(),
        }
    }
}

pub struct RunningMiner {
    pub control_endpoint: String,
    inner: Arc<Mutex<SessionInner>>,
    wake: Arc<Notify>,
    ctrl_task: tokio::task::JoinHandle<()>,
    work_task: tokio::task::JoinHandle<()>,
}

impl RunningMiner {
    pub fn start(cfg: MinerConfig) -> Result<Self, String> {
        let mut listener =
            IpcServerListener::bind(&cfg.control_ipc_endpoint).map_err(|e| e.to_string())?;
        let inner = Arc::new(Mutex::new(SessionInner::new(
            cfg.default_mode,
            cfg.default_cpu_duty_pct,
            cfg.default_threads,
        )));
        let wake = Arc::new(Notify::new());
        let sem = Arc::new(Semaphore::new(MAX_IPC_CONCURRENT_CONNS));

        let ctrl_inner = Arc::clone(&inner);
        let ctrl_wake = Arc::clone(&wake);
        let ctrl_tok = cfg.control_ipc_token.clone();
        let ctrl_task = tokio::spawn(async move {
            loop {
                let Ok(mut stream) = listener.accept().await else {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    continue;
                };
                let Ok(permit) = Arc::clone(&sem).try_acquire_owned() else {
                    drop(stream);
                    continue;
                };
                let ic = Arc::clone(&ctrl_inner);
                let wc = Arc::clone(&ctrl_wake);
                let tc = ctrl_tok.clone();
                tokio::spawn(async move {
                    let _permit = permit;
                    let mut authed = false;
                    loop {
                        let req: IpcEnvelope<MinerCtrlRequest> =
                            match read_frame(&mut stream, DEFAULT_IPC_TIMEOUT).await {
                                Ok(r) => r,
                                Err(_) => break, // Client disconnect NEVER cancels active mining!
                            };
                        let rid = req.req_id;
                        let resp = if !authed {
                            match req.payload {
                                MinerCtrlRequest::Hello {
                                    channel,
                                    auth_token,
                                    ..
                                } if channel == CHANNEL_MINER_CTRL
                                    && constant_time_eq_token(&auth_token, &tc) =>
                                {
                                    authed = true;
                                    MinerCtrlResponse::HelloAck {
                                        channel,
                                        miner_version: env!("CARGO_PKG_VERSION").into(),
                                    }
                                }
                                _ => MinerCtrlResponse::Error(IpcErrorPayload {
                                    code: IpcErrorCode::Unauthorized,
                                    message: "expected valid Hello on miner-ctrl-v1".into(),
                                }),
                            }
                        } else {
                            handle_ctrl_cmd(&ic, &wc, req.payload)
                        };
                        if write_frame(
                            &mut stream,
                            &IpcEnvelope::new(rid, resp),
                            DEFAULT_IPC_TIMEOUT,
                        )
                        .await
                        .is_err()
                        {
                            break;
                        }
                    }
                });
            }
        });

        let work_inner = Arc::clone(&inner);
        let work_wake = Arc::clone(&wake);
        let work_ep = cfg.control_ipc_endpoint.clone();
        let work_task = tokio::spawn(async move {
            miner_worker_loop(cfg, work_inner, work_wake).await;
        });

        Ok(Self {
            control_endpoint: work_ep,
            inner,
            wake,
            ctrl_task,
            work_task,
        })
    }

    pub fn telemetry(&self) -> MinerTelemetry {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .snapshot()
    }

    pub async fn shutdown(self) {
        {
            let mut s = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            s.state = MinerState::Stopping;
            s.want_running = false;
            s.want_shutdown = true;
            s.cancel.store(true, Ordering::SeqCst);
        }
        self.wake.notify_waiters();
        let _ = tokio::time::timeout(Duration::from_secs(5), self.work_task).await;
        self.ctrl_task.abort();
        let mut s = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        s.state = MinerState::Stopped;
        s.scratch_count_miner = 0;
    }
}

fn handle_ctrl_cmd(
    inner: &Arc<Mutex<SessionInner>>,
    wake: &Arc<Notify>,
    req: MinerCtrlRequest,
) -> MinerCtrlResponse {
    match req {
        MinerCtrlRequest::Hello { .. } => MinerCtrlResponse::Error(IpcErrorPayload {
            code: IpcErrorCode::BadRequest,
            message: "already authenticated".into(),
        }),
        MinerCtrlRequest::Ping => MinerCtrlResponse::Pong,
        MinerCtrlRequest::GetStatus => {
            let s = inner.lock().unwrap_or_else(|e| e.into_inner());
            MinerCtrlResponse::Status(s.snapshot())
        }
        MinerCtrlRequest::StartSession {
            payout_address,
            mode,
            cpu_duty_pct,
            threads,
        } => {
            let owner = match decode_owner_address(AddressNetwork::active(), &payout_address) {
                Ok(o) => o,
                Err(e) => {
                    return MinerCtrlResponse::Error(IpcErrorPayload {
                        code: IpcErrorCode::InvalidPayoutAddress,
                        message: e.to_string(),
                    })
                }
            };
            let snap = {
                let mut s = inner.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(m) = mode {
                    s.mode = m;
                }
                if let Some(d) = cpu_duty_pct {
                    s.cpu_duty_pct = d.clamp(10, 100);
                }
                if let Some(t) = threads {
                    s.requested_threads = if t == 0 { None } else { Some(t.clamp(1, 64)) };
                }
                s.generation = s.generation.wrapping_add(1);
                s.payout_address = Some(payout_address);
                s.payout_owner_hex = Some(owner.to_hex());
                s.pause_reason = None;
                s.last_error = None;
                s.session_attempts_live.store(0, Ordering::Relaxed);
                s.session_started_at = Some(Instant::now());
                s.want_running = true;
                s.cancel.store(true, Ordering::SeqCst);
                s.state = MinerState::Running;
                s.snapshot()
            };
            wake.notify_waiters();
            MinerCtrlResponse::Ack(snap)
        }
        MinerCtrlRequest::PauseSession { reason } => {
            let snap = {
                let mut s = inner.lock().unwrap_or_else(|e| e.into_inner());
                s.want_running = false;
                s.cancel.store(true, Ordering::SeqCst);
                s.pause_reason = Some(reason.unwrap_or_else(|| "user_paused".into()));
                s.state = MinerState::Paused;
                s.job_id = None;
                s.snapshot()
            };
            wake.notify_waiters();
            MinerCtrlResponse::Ack(snap)
        }
        MinerCtrlRequest::ResumeSession => {
            let snap = {
                let mut s = inner.lock().unwrap_or_else(|e| e.into_inner());
                if s.payout_owner_hex.is_none() {
                    return MinerCtrlResponse::Error(IpcErrorPayload {
                        code: IpcErrorCode::InvalidPayoutAddress,
                        message: "no payout address configured; call start_session".into(),
                    });
                }
                s.want_running = true;
                s.cancel.store(false, Ordering::SeqCst);
                s.pause_reason = None;
                s.last_error = None;
                s.session_attempts_live.store(0, Ordering::Relaxed);
                s.session_started_at = Some(Instant::now());
                s.state = MinerState::Running;
                s.snapshot()
            };
            wake.notify_waiters();
            MinerCtrlResponse::Ack(snap)
        }
        MinerCtrlRequest::StopSession => {
            let snap = {
                let mut s = inner.lock().unwrap_or_else(|e| e.into_inner());
                s.want_running = false;
                s.cancel.store(true, Ordering::SeqCst);
                s.pause_reason = None;
                s.job_id = None;
                s.job_started_at = None;
                s.state = MinerState::Idle;
                s.snapshot()
            };
            wake.notify_waiters();
            MinerCtrlResponse::Ack(snap)
        }
    }
}

async fn node_rpc<S>(
    stream: &mut S,
    seq: &mut u64,
    payload: NodeMinerRequest,
) -> Result<NodeMinerResponse, String>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    *seq = seq.wrapping_add(1);
    let rid = *seq;
    write_frame(stream, &IpcEnvelope::new(rid, payload), DEFAULT_IPC_TIMEOUT)
        .await
        .map_err(|e| e.to_string())?;
    let resp: IpcEnvelope<NodeMinerResponse> = read_frame(stream, Duration::from_secs(30))
        .await
        .map_err(|e| e.to_string())?;
    Ok(resp.payload)
}

async fn miner_worker_loop(cfg: MinerConfig, inner: Arc<Mutex<SessionInner>>, wake: Arc<Notify>) {
    let mut seq = 0u64;
    let mut automatic = None;
    let mut local_scratches: Vec<ConsensusPowScratch> = Vec::new();
    let (attempts_total_live, session_attempts_live, cancel) = {
        let s = inner.lock().unwrap_or_else(|e| e.into_inner());
        (
            Arc::clone(&s.attempts_total_live),
            Arc::clone(&s.session_attempts_live),
            Arc::clone(&s.cancel),
        )
    };

    loop {
        let (want_shutdown, want_running, mode, requested_threads, owner_hex, generation) = {
            let s = inner.lock().unwrap_or_else(|e| e.into_inner());
            (
                s.want_shutdown,
                s.want_running,
                s.mode,
                s.requested_threads,
                s.payout_owner_hex.clone(),
                s.generation,
            )
        };
        if want_shutdown {
            local_scratches.clear();
            inner
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .scratch_count_miner = 0;
            return;
        }
        if !want_running {
            automatic = None;
            // Release all local 128 MiB scratches immediately while idle/paused.
            if !local_scratches.is_empty() {
                local_scratches.clear();
                inner
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .scratch_count_miner = 0;
            }
            tokio::select! {
                _ = wake.notified() => {},
                _ = tokio::time::sleep(Duration::from_millis(250)) => {},
            }
            continue;
        }
        let Some(owner_hex) = owner_hex else {
            tokio::time::sleep(Duration::from_millis(100)).await;
            continue;
        };

        // Ensure fallibly allocated local scratches match selected mode & thread count.
        let desired_local: usize = match mode {
            MiningMode::SingleScratch => 0,
            MiningMode::TwoScratch => 1,
            MiningMode::MultiScratch => requested_threads
                .filter(|&n| n > 0)
                .unwrap_or_else(|| *automatic.get_or_insert_with(default_auto_threads))
                .clamp(1, 64) as usize,
        };
        if local_scratches.len() > desired_local {
            local_scratches.truncate(desired_local);
        }
        while local_scratches.len() < desired_local {
            match ConsensusPowScratch::try_new_devnet() {
                Ok(sc) => local_scratches.push(sc),
                Err(e) => {
                    let mut s = inner.lock().unwrap_or_else(|e| e.into_inner());
                    if local_scratches.is_empty() {
                        s.mode = MiningMode::SingleScratch;
                        s.pause_reason = Some("scratch_alloc_fallback".into());
                        s.last_error = Some(e.to_string());
                    } else {
                        s.last_error = Some(format!(
                            "allocated {} of {} scratches: {e}",
                            local_scratches.len(),
                            desired_local
                        ));
                    }
                    break;
                }
            }
        }
        inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .scratch_count_miner = local_scratches.len() as u32;

        // Connect & authenticate to Node `node-miner-v1` IPC
        let mut conn = match connect(&cfg.node_ipc_endpoint).await {
            Ok(c) => c,
            Err(e) => {
                let mut s = inner.lock().unwrap_or_else(|e| e.into_inner());
                s.node_connected = false;
                s.want_running = false;
                s.state = MinerState::Paused;
                s.pause_reason = Some("node_disconnected".into());
                s.last_error = Some(e.to_string());
                s.job_id = None;
                continue;
            }
        };
        let hello_ok = matches!(
            node_rpc(
                &mut conn,
                &mut seq,
                NodeMinerRequest::Hello {
                    channel: CHANNEL_NODE_MINER.into(),
                    auth_token: cfg.node_ipc_token.clone(),
                    client_name: "upow-miner".into(),
                }
            )
            .await,
            Ok(NodeMinerResponse::HelloAck { .. })
        );
        if !hello_ok {
            let mut s = inner.lock().unwrap_or_else(|e| e.into_inner());
            s.node_connected = false;
            s.want_running = false;
            s.state = MinerState::Error;
            s.last_error = Some("node IPC Hello rejected".into());
            continue;
        }
        inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .node_connected = true;

        {
            let s = inner.lock().unwrap_or_else(|e| e.into_inner());
            if !s.want_running || s.want_shutdown || s.generation != generation {
                continue;
            }
            cancel.store(false, Ordering::SeqCst);
        }
        let session_current = || {
            let s = inner.lock().unwrap_or_else(|e| e.into_inner());
            s.want_running && !s.want_shutdown && s.generation == generation
        };

        // Inner active-session loop on authenticated node IPC connection
        let mut active_job: Option<MiningJobDto> = None;
        let mut next_nonce = 0u64;
        let mut nonces_since_status = 0u64;
        loop {
            let (shut, run_flag, cur_mode, cur_threads, cur_duty) = {
                let s = inner.lock().unwrap_or_else(|e| e.into_inner());
                (
                    s.want_shutdown,
                    s.want_running && s.generation == generation,
                    s.mode,
                    s.requested_threads,
                    s.cpu_duty_pct,
                )
            };
            if shut || !run_flag || cur_mode != mode || cur_threads != requested_threads {
                if let Some(ref j) = active_job {
                    let _ = node_rpc(
                        &mut conn,
                        &mut seq,
                        NodeMinerRequest::CancelJob {
                            job_id: j.job_id.clone(),
                        },
                    )
                    .await;
                }
                break;
            }

            if active_job.is_none() {
                // Check node status first so syncing/not_ready cleanly updates MinerState
                match node_rpc(&mut conn, &mut seq, NodeMinerRequest::GetNodeMiningStatus).await {
                    Ok(NodeMinerResponse::NodeMiningStatus(ns)) => {
                        let wait = {
                            let mut s = inner.lock().unwrap_or_else(|e| e.into_inner());
                            // A control command may have completed while the RPC was in flight.
                            if !s.want_running || s.want_shutdown || s.generation != generation {
                                continue;
                            }
                            s.pow_queue_depth = ns.pow_queue_depth;
                            s.verify_wait_p95_ms = ns.verify_wait_p95_ms;
                            s.active_height = ns.active_height;
                            if ns.syncing || !ns.ready {
                                s.state = MinerState::WaitingForSync;
                                s.pause_reason = Some(if ns.syncing {
                                    "waiting_for_sync".into()
                                } else {
                                    "node_not_ready".into()
                                });
                                true
                            } else {
                                s.state = MinerState::Running;
                                s.pause_reason = None;
                                false
                            }
                        };
                        if wait {
                            tokio::time::sleep(Duration::from_millis(200)).await;
                            continue;
                        }
                    }
                    Ok(_) | Err(_) => {
                        let mut s = inner.lock().unwrap_or_else(|e| e.into_inner());
                        s.node_connected = false;
                        s.want_running = false;
                        s.state = MinerState::Paused;
                        s.pause_reason = Some("node_disconnected".into());
                        s.job_id = None;
                        break;
                    }
                }

                match node_rpc(
                    &mut conn,
                    &mut seq,
                    NodeMinerRequest::GetMiningJob {
                        payout_owner_hex: owner_hex.clone(),
                        lease_secs: cfg.lease_secs,
                        nonce_span: cfg.nonce_span,
                    },
                )
                .await
                {
                    Ok(NodeMinerResponse::JobIssued(job)) => {
                        next_nonce = job.nonce_start;
                        let mut s = inner.lock().unwrap_or_else(|e| e.into_inner());
                        if !s.want_running || s.want_shutdown || s.generation != generation {
                            active_job = Some(job);
                            continue;
                        }
                        s.job_id = Some(job.job_id.clone());
                        s.job_started_at = Some(Instant::now());
                        s.active_height = job.height.saturating_sub(1);
                        active_job = Some(job);
                    }
                    Ok(NodeMinerResponse::Error(err)) => {
                        {
                            let mut s = inner.lock().unwrap_or_else(|e| e.into_inner());
                            // A control command may have completed while the RPC was in flight.
                            if !s.want_running || s.want_shutdown || s.generation != generation {
                                continue;
                            }
                            if err.code == IpcErrorCode::Syncing
                                || err.code == IpcErrorCode::NotReady
                            {
                                s.state = MinerState::WaitingForSync;
                                s.pause_reason = Some(err.message);
                            } else {
                                s.last_error = Some(err.message);
                            }
                        }
                        tokio::time::sleep(Duration::from_millis(200)).await;
                        continue;
                    }
                    Err(e) => {
                        let mut s = inner.lock().unwrap_or_else(|e| e.into_inner());
                        s.node_connected = false;
                        s.want_running = false;
                        s.state = MinerState::Paused;
                        s.pause_reason = Some("node_disconnected".into());
                        s.last_error = Some(e);
                        s.job_id = None;
                        break;
                    }
                    _ => continue,
                }
            }

            if !session_current() {
                continue;
            }
            let job = active_job.as_ref().unwrap().clone();
            let now_u = unix_now();
            if now_u > job.expires_at_unix
                || next_nonce >= job.nonce_start.saturating_add(job.nonce_count)
            {
                inner.lock().unwrap_or_else(|e| e.into_inner()).stale_jobs += 1;
                active_job = None;
                continue;
            }

            if !local_scratches.is_empty() {
                // Local parallel path: `TwoScratch` (1 OS thread) or `MultiScratch` (N OS threads).
                // Evaluates off the Tokio runtime; submits ONLY `(job_id, nonce)` for node re-verify!
                let Ok(hdr_bytes) = hex::decode(&job.header_hex) else {
                    active_job = None;
                    continue;
                };
                let Ok(base_hdr) = BlockHeader::decode(&hdr_bytes) else {
                    active_job = None;
                    continue;
                };
                let Ok(tgt_bytes) = hex::decode(&job.expected_target_hex) else {
                    active_job = None;
                    continue;
                };
                let Ok(tgt_arr) = <[u8; 32]>::try_from(tgt_bytes) else {
                    active_job = None;
                    continue;
                };
                let target = Target256(tgt_arr);
                let job_end = job.nonce_start.saturating_add(job.nonce_count);
                let expires_at = job.expires_at_unix;
                let batch_cancel = Arc::clone(&cancel);
                let epoch_stale = Arc::new(AtomicBool::new(false));
                let batch_epoch_stale = Arc::clone(&epoch_stale);
                let batch_total = Arc::clone(&attempts_total_live);
                let batch_session = Arc::clone(&session_attempts_live);
                let mut scratches = std::mem::take(&mut local_scratches);

                // Spawn lightweight secondary IPC watcher so new-block epochs abort workers in <1ms.
                let watcher_ep = cfg.node_ipc_endpoint.clone();
                let watcher_tok = cfg.node_ipc_token.clone();
                let watcher_epoch = job.mining_epoch;
                let watcher_stale = Arc::clone(&epoch_stale);
                let watcher_task = tokio::spawn(async move {
                    if let Ok(mut wconn) = connect(&watcher_ep).await {
                        let mut wseq = 0u64;
                        let hello_ok = matches!(
                            node_rpc(
                                &mut wconn,
                                &mut wseq,
                                NodeMinerRequest::Hello {
                                    channel: CHANNEL_NODE_MINER.into(),
                                    auth_token: watcher_tok,
                                    client_name: "upow-miner-epoch-watch".into(),
                                },
                            )
                            .await,
                            Ok(NodeMinerResponse::HelloAck { .. })
                        );
                        if hello_ok {
                            if let Ok(NodeMinerResponse::EpochChanged { changed: true, .. }) =
                                node_rpc(
                                    &mut wconn,
                                    &mut wseq,
                                    NodeMinerRequest::WaitEpochChange {
                                        known_epoch: watcher_epoch,
                                        timeout_ms: 3_000,
                                    },
                                )
                                .await
                            {
                                watcher_stale.store(true, Ordering::SeqCst);
                            }
                        }
                    }
                });

                let join_res = tokio::task::spawn_blocking(move || {
                    let next_nonce_atomic = AtomicU64::new(next_nonce);
                    let found = AtomicBool::new(false);
                    let winning_nonce = Mutex::new(None::<u64>);
                    let batch_deadline = Instant::now() + Duration::from_millis(3_000);

                    std::thread::scope(|scope| {
                        for sc in scratches.iter_mut() {
                            let cancel_ref = &batch_cancel;
                            let stale_ref = &batch_epoch_stale;
                            let found_ref = &found;
                            let next_ref = &next_nonce_atomic;
                            let win_ref = &winning_nonce;
                            let total_ref = &batch_total;
                            let session_ref = &batch_session;
                            let hdr_tpl = base_hdr.clone();
                            scope.spawn(move || {
                                let mut hdr = hdr_tpl;
                                while !cancel_ref.load(Ordering::Relaxed)
                                    && !stale_ref.load(Ordering::Relaxed)
                                    && !found_ref.load(Ordering::Relaxed)
                                    && Instant::now() < batch_deadline
                                    && unix_now() <= expires_at
                                {
                                    let nonce = next_ref.fetch_add(1, Ordering::Relaxed);
                                    if nonce >= job_end {
                                        break;
                                    }
                                    let t_nonce = Instant::now();
                                    hdr.nonce = nonce;
                                    let eval_res = evaluate_consensus_header_pow(
                                        &hdr,
                                        &target,
                                        &Target256::POW_LIMIT,
                                        sc,
                                    );
                                    total_ref.fetch_add(1, Ordering::Relaxed);
                                    session_ref.fetch_add(1, Ordering::Relaxed);
                                    if let Ok(ev) = eval_res {
                                        if ev.accepted {
                                            if !found_ref.swap(true, Ordering::SeqCst) {
                                                if let Ok(mut w) = win_ref.lock() {
                                                    *w = Some(nonce);
                                                }
                                            }
                                            break;
                                        }
                                    }
                                    if cur_duty < 100 {
                                        let work_ms = t_nonce.elapsed().as_millis() as u64;
                                        let mut sleep_ms = work_ms
                                            .saturating_mul(u64::from(100 - cur_duty))
                                            / u64::from(cur_duty.max(1));
                                        sleep_ms = sleep_ms.min(500);
                                        while sleep_ms > 0
                                            && !cancel_ref.load(Ordering::Relaxed)
                                            && !stale_ref.load(Ordering::Relaxed)
                                            && !found_ref.load(Ordering::Relaxed)
                                        {
                                            let chunk = sleep_ms.min(25);
                                            std::thread::sleep(Duration::from_millis(chunk));
                                            sleep_ms -= chunk;
                                        }
                                    }
                                }
                            });
                        }
                    });

                    let win = winning_nonce.into_inner().unwrap_or(None);
                    let consumed_next = next_nonce_atomic.load(Ordering::Relaxed).min(job_end);
                    (scratches, win, consumed_next)
                })
                .await;
                watcher_task.abort();

                match join_res {
                    Ok((returned_scratches, win_opt, consumed_next)) => {
                        local_scratches = returned_scratches;
                        next_nonce = consumed_next;
                        if !session_current() {
                            continue;
                        }
                        if let Some(win_nonce) = win_opt {
                            inner.lock().unwrap_or_else(|e| e.into_inner()).found_blocks += 1;
                            match node_rpc(
                                &mut conn,
                                &mut seq,
                                NodeMinerRequest::SubmitCandidate {
                                    job_id: job.job_id.clone(),
                                    nonce: win_nonce,
                                },
                            )
                            .await
                            {
                                Ok(NodeMinerResponse::CandidateResult(cr)) => {
                                    let mut s = inner.lock().unwrap_or_else(|e| e.into_inner());
                                    match cr.status {
                                        CandidateCommitStatus::Committed
                                        | CandidateCommitStatus::AlreadyCommitted => {
                                            s.accepted_blocks += 1;
                                            if let Some(h) = cr.height {
                                                s.active_height = h;
                                            }
                                        }
                                        CandidateCommitStatus::StaleJob
                                        | CandidateCommitStatus::LeaseExpired => {
                                            s.stale_jobs += 1;
                                        }
                                        CandidateCommitStatus::RejectedInvalidPow => {
                                            s.rejected_candidates += 1;
                                        }
                                    }
                                    active_job = None;
                                }
                                Err(e) => {
                                    let mut s = inner.lock().unwrap_or_else(|e| e.into_inner());
                                    s.node_connected = false;
                                    s.want_running = false;
                                    s.state = MinerState::Paused;
                                    s.pause_reason = Some("node_disconnected".into());
                                    s.last_error = Some(e);
                                    break;
                                }
                                _ => {
                                    active_job = None;
                                }
                            }
                        } else if epoch_stale.load(Ordering::Relaxed) {
                            inner.lock().unwrap_or_else(|e| e.into_inner()).stale_jobs += 1;
                            active_job = None;
                        } else if !cancel.load(Ordering::Relaxed) {
                            match node_rpc(
                                &mut conn,
                                &mut seq,
                                NodeMinerRequest::GetNodeMiningStatus,
                            )
                            .await
                            {
                                Ok(NodeMinerResponse::NodeMiningStatus(ns)) => {
                                    let mut s = inner.lock().unwrap_or_else(|e| e.into_inner());
                                    s.pow_queue_depth = ns.pow_queue_depth;
                                    s.verify_wait_p95_ms = ns.verify_wait_p95_ms;
                                    s.active_height = ns.active_height;
                                    if ns.mining_epoch != job.mining_epoch
                                        || ns.syncing
                                        || !ns.ready
                                    {
                                        if ns.mining_epoch != job.mining_epoch {
                                            s.stale_jobs += 1;
                                        }
                                        active_job = None;
                                    }
                                }
                                Ok(_) | Err(_) => {
                                    let mut s = inner.lock().unwrap_or_else(|e| e.into_inner());
                                    s.node_connected = false;
                                    s.want_running = false;
                                    s.state = MinerState::Paused;
                                    s.pause_reason = Some("node_disconnected".into());
                                    s.job_id = None;
                                    break;
                                }
                            }
                        }
                    }
                    Err(e) => {
                        let mut s = inner.lock().unwrap_or_else(|e| e.into_inner());
                        s.last_error = Some(format!("worker join error: {e}"));
                        s.scratch_count_miner = 0;
                        break;
                    }
                }
            } else {
                // SINGLE-SCRATCH mode (low1g default): 1 nonce slice on Node's shared PowScheduler!
                let eval_start = Instant::now();
                let nonce = next_nonce;
                next_nonce = next_nonce.wrapping_add(1);
                match node_rpc(
                    &mut conn,
                    &mut seq,
                    NodeMinerRequest::EvalSingleNonce {
                        job_id: job.job_id.clone(),
                        nonce,
                    },
                )
                .await
                {
                    Ok(NodeMinerResponse::SingleNonceResult {
                        accepted, stale, ..
                    }) => {
                        attempts_total_live.fetch_add(1, Ordering::Relaxed);
                        session_attempts_live.fetch_add(1, Ordering::Relaxed);
                        if stale {
                            inner.lock().unwrap_or_else(|e| e.into_inner()).stale_jobs += 1;
                        }
                        nonces_since_status = nonces_since_status.saturating_add(1);
                        if nonces_since_status >= 16 {
                            nonces_since_status = 0;
                            if let Ok(NodeMinerResponse::NodeMiningStatus(ns)) =
                                node_rpc(&mut conn, &mut seq, NodeMinerRequest::GetNodeMiningStatus)
                                    .await
                            {
                                let mut s = inner.lock().unwrap_or_else(|e| e.into_inner());
                                s.pow_queue_depth = ns.pow_queue_depth;
                                s.verify_wait_p95_ms = ns.verify_wait_p95_ms;
                                s.active_height = ns.active_height;
                            }
                        }
                        if stale {
                            active_job = None;
                            continue;
                        }
                        if !session_current() {
                            continue;
                        }
                        if accepted {
                            inner.lock().unwrap_or_else(|e| e.into_inner()).found_blocks += 1;
                            match node_rpc(
                                &mut conn,
                                &mut seq,
                                NodeMinerRequest::SubmitCandidate {
                                    job_id: job.job_id.clone(),
                                    nonce,
                                },
                            )
                            .await
                            {
                                Ok(NodeMinerResponse::CandidateResult(cr)) => {
                                    let mut s = inner.lock().unwrap_or_else(|e| e.into_inner());
                                    match cr.status {
                                        CandidateCommitStatus::Committed
                                        | CandidateCommitStatus::AlreadyCommitted => {
                                            s.accepted_blocks += 1;
                                            if let Some(h) = cr.height {
                                                s.active_height = h;
                                            }
                                        }
                                        CandidateCommitStatus::StaleJob
                                        | CandidateCommitStatus::LeaseExpired => {
                                            s.stale_jobs += 1;
                                        }
                                        CandidateCommitStatus::RejectedInvalidPow => {
                                            s.rejected_candidates += 1;
                                        }
                                    }
                                }
                                Err(e) => {
                                    let mut s = inner.lock().unwrap_or_else(|e| e.into_inner());
                                    s.node_connected = false;
                                    s.want_running = false;
                                    s.state = MinerState::Paused;
                                    s.pause_reason = Some("node_disconnected".into());
                                    s.last_error = Some(e);
                                    break;
                                }
                                _ => {}
                            }
                            active_job = None;
                        }
                    }
                    Ok(NodeMinerResponse::Error(err)) => {
                        if err.code == IpcErrorCode::StaleJob
                            || err.code == IpcErrorCode::LeaseExpired
                        {
                            inner.lock().unwrap_or_else(|e| e.into_inner()).stale_jobs += 1;
                            active_job = None;
                        } else if err.code == IpcErrorCode::QuotaExceeded {
                            tokio::time::sleep(Duration::from_millis(25)).await;
                        } else {
                            inner.lock().unwrap_or_else(|e| e.into_inner()).last_error =
                                Some(err.message);
                            tokio::time::sleep(Duration::from_millis(100)).await;
                        }
                    }
                    Err(e) => {
                        let mut s = inner.lock().unwrap_or_else(|e| e.into_inner());
                        s.node_connected = false;
                        s.want_running = false;
                        s.state = MinerState::Paused;
                        s.pause_reason = Some("node_disconnected".into());
                        s.last_error = Some(e);
                        s.job_id = None;
                        break;
                    }
                    _ => {}
                }

                // CPU duty-cycle pacing (10..=100)
                if cur_duty < 100 {
                    let work_ms = eval_start.elapsed().as_millis() as u64;
                    let sleep_ms = work_ms.saturating_mul(u64::from(100 - cur_duty))
                        / u64::from(cur_duty.max(1));
                    if sleep_ms > 0 {
                        tokio::time::sleep(Duration::from_millis(sleep_ms.min(500))).await;
                    }
                } else {
                    tokio::task::yield_now().await;
                }
            }
        }
    }
}
