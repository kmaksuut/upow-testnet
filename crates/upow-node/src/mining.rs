//! Decoupled Node mining job manager & `node-miner-v1` local IPC server.
//!
//! Security & lifecycle guarantees:
//! - Templates stay inside Node (bounded `<= 16` active jobs); only job header metadata crosses IPC.
//! - Miner NEVER supplies a `VerifiedHeaderToken` or verification claim; Node always verifies
//!   via its own `PowScheduler` (`128 MiB` Argon2d) before committing.
//! - Single-scratch mode (`low1g`) runs **1 nonce** per `PowScheduler::enqueue_mine` slice so
//!   pending verification work always preempts between nonces, and `StoreActor` is never blocked.
//! - Duplicate candidate submissions are idempotent via a bounded `<= 64` commit ring.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use rand::RngCore;
use tokio::sync::Semaphore;
use upow_consensus::ChainManifest;
use upow_crypto::{block_id, tx_id, tx_merkle_coinbase_branch};
use upow_ipc::{
    constant_time_eq_token, generate_ipc_token, read_frame, write_frame, CandidateCommitStatus,
    CandidateResultDto, IpcEnvelope, IpcErrorCode, IpcErrorPayload, IpcServerListener,
    MiningJobDto, NodeMinerRequest, NodeMinerResponse, NodeMiningStatusDto, CHANNEL_NODE_MINER,
    DEFAULT_IPC_TIMEOUT, MAX_IPC_CONCURRENT_CONNS,
};
use upow_pow::VerifiedHeaderToken;
use upow_primitives::{Block, BlockHeader, Hash384, Target256};

use crate::node::{NodeError, NodeHandle};
use crate::pow_scheduler::{PowPriority, PowScheduleError};

/// Bounded shared immutable templates (max 64 templates / 64 MiB) + up to 512 lightweight leases.
/// NEVER silently evicts valid unexpired leases (K09/K10).
const MAX_SHARED_TEMPLATES: usize = 64;
const MAX_SHARED_TEMPLATES_BYTES: usize = 64 * 1024 * 1024;
const MAX_ACTIVE_JOBS: usize = 512;
const MAX_RECENT_COMMITS: usize = 128;
const MAX_LEASE_SECS: u64 = 120;
const MAX_NONCE_SPAN: u64 = 1_000_000;

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

pub(crate) struct SharedTemplate {
    pub template: Block,
    pub encoded_len: usize,
    pub coinbase_tx_hex: String,
    pub coinbase_merkle_branch: Vec<String>,
    pub expected_subsidy_atomic: String,
}

pub(crate) struct StoredJob {
    pub shared: Arc<SharedTemplate>,
    pub expected_target: Target256,
    pub mining_epoch: u64,
    pub nonce_start: u64,
    pub nonce_count: u64,
    pub expires_at_unix: u64,
    pub cancelled: bool,
    pub verified_token: Option<(u64, VerifiedHeaderToken)>,
}

impl StoredJob {
    pub fn nonce_in_range(&self, nonce: u64) -> bool {
        let start = u128::from(self.nonce_start);
        let end = start + u128::from(self.nonce_count);
        let n = u128::from(nonce);
        n >= start && n < end
    }
}

pub(crate) struct MiningJobStore {
    pub node_session_id: String,
    pub jobs: HashMap<String, StoredJob>,
    templates: HashMap<(u64, Vec<u8>, Hash384), Arc<SharedTemplate>>,
    template_order: VecDeque<(u64, Vec<u8>, Hash384)>,
    total_template_bytes: usize,
    recent_commits: HashMap<Hash384, u64>,
    commit_order: VecDeque<Hash384>,
    recent_job_commits: HashMap<(String, u64), (Hash384, u64)>,
    job_commit_order: VecDeque<(String, u64)>,
    next_nonce_cursor: u64,
}

impl Default for MiningJobStore {
    fn default() -> Self {
        Self::new()
    }
}

impl MiningJobStore {
    pub fn new() -> Self {
        Self {
            node_session_id: generate_ipc_token()[..16].to_string(),
            jobs: HashMap::new(),
            templates: HashMap::new(),
            template_order: VecDeque::new(),
            total_template_bytes: 0,
            recent_commits: HashMap::new(),
            commit_order: VecDeque::new(),
            recent_job_commits: HashMap::new(),
            job_commit_order: VecDeque::new(),
            next_nonce_cursor: rand::rngs::OsRng.next_u64(),
        }
    }

    pub fn reap_expired(&mut self, now_unix: u64) {
        self.jobs.retain(|_, j| !j.cancelled && j.expires_at_unix > now_unix);
    }

    #[allow(clippy::too_many_arguments)]
    pub fn insert_job_checked(
        &mut self,
        template: Block,
        expected_target: Target256,
        mining_epoch: u64,
        lease_secs: u64,
        nonce_span: u64,
        tx_count: usize,
        total_fees_atomic: String,
        now_unix: u64,
    ) -> Result<MiningJobDto, &'static str> {
        self.reap_expired(now_unix);
        if self.jobs.len() >= MAX_ACTIVE_JOBS {
            return Err("mining lease table full; retry after backoff");
        }
        let encoded_len = template.encode().map(|b| b.len()).unwrap_or(234);
        // Share immutable template across leases with identical `(epoch, coinbase_bytes, tx_root)`
        // so newly admitted mempool transactions never collide with a cached empty template.
        let cb_raw = template
            .transactions
            .first()
            .and_then(|tx| tx.encode_framed().ok())
            .unwrap_or_default();
        let tpl_key = (mining_epoch, cb_raw.clone(), template.header.tx_root);
        let shared = if let Some(existing) = self.templates.get(&tpl_key) {
            Arc::clone(existing)
        } else {
            while self.templates.len() >= MAX_SHARED_TEMPLATES
                || self.total_template_bytes.saturating_add(encoded_len) > MAX_SHARED_TEMPLATES_BYTES
            {
                if let Some(old_key) = self.template_order.pop_front() {
                    if let Some(removed) = self.templates.remove(&old_key) {
                        self.total_template_bytes = self
                            .total_template_bytes
                            .saturating_sub(removed.encoded_len);
                    }
                } else {
                    break;
                }
            }
            let mut tids = Vec::with_capacity(template.transactions.len());
            for tx in &template.transactions {
                if let Ok(b) = tx.body.encode() {
                    tids.push(tx_id(&b));
                }
            }
            let coinbase_merkle_branch = tx_merkle_coinbase_branch(&tids)
                .into_iter()
                .map(|h| h.to_hex())
                .collect();
            let expected_subsidy_atomic = template
                .transactions
                .first()
                .and_then(|tx| match &tx.body {
                    upow_primitives::TxBody::Coinbase(cb) => Some(cb.claimed_subsidy.to_string()),
                    _ => None,
                })
                .unwrap_or_else(|| "0".into());
            let arc = Arc::new(SharedTemplate {
                template,
                encoded_len,
                coinbase_tx_hex: hex::encode(&cb_raw),
                coinbase_merkle_branch,
                expected_subsidy_atomic,
            });
            self.template_order.push_back(tpl_key.clone());
            self.total_template_bytes = self.total_template_bytes.saturating_add(encoded_len);
            self.templates.insert(tpl_key, Arc::clone(&arc));
            arc
        };

        let job_id = generate_ipc_token()[..24].to_string();
        let clamped_lease = lease_secs.clamp(5, MAX_LEASE_SECS);
        let clamped_span = nonce_span.clamp(1, MAX_NONCE_SPAN);
        if self.next_nonce_cursor.checked_add(clamped_span).is_none() {
            self.next_nonce_cursor = 0;
        }
        let nonce_start = self.next_nonce_cursor;
        self.next_nonce_cursor = self.next_nonce_cursor.wrapping_add(clamped_span);
        let expires_at_unix = now_unix.saturating_add(clamped_lease);

        let dto = MiningJobDto {
            job_id: job_id.clone(),
            node_session_id: self.node_session_id.clone(),
            schema_version: 2,
            chain_id_hex: ChainManifest::active_network().chain_id.to_hex(),
            parent_id_hex: shared.template.header.parent_id.to_hex(),
            height: shared.template.header.height,
            mining_epoch,
            header_hex: hex::encode(shared.template.header.encode()),
            expected_target_hex: hex::encode(expected_target.0),
            share_target_hex: None,
            nonce_start,
            nonce_count: clamped_span,
            nonce_start_str: nonce_start.to_string(),
            nonce_count_str: clamped_span.to_string(),
            expires_at_unix,
            issued_at_unix: now_unix,
            tx_count,
            total_fees_atomic,
            coinbase_tx_hex: shared.coinbase_tx_hex.clone(),
            coinbase_merkle_branch: shared.coinbase_merkle_branch.clone(),
            expected_subsidy_atomic: shared.expected_subsidy_atomic.clone(),
        };
        self.jobs.insert(
            job_id,
            StoredJob {
                shared,
                expected_target,
                mining_epoch,
                nonce_start,
                nonce_count: clamped_span,
                expires_at_unix,
                cancelled: false,
                verified_token: None,
            },
        );
        Ok(dto)
    }

    pub fn invalidate_stale_epoch(&mut self, current_epoch: u64) {
        self.jobs.retain(|_, j| j.mining_epoch == current_epoch);
        let stale_tpls: Vec<(u64, Vec<u8>, Hash384)> = self
            .templates
            .iter()
            .filter(|((ep, _, _), _)| *ep != current_epoch)
            .map(|(k, _)| k.clone())
            .collect();
        for k in stale_tpls {
            if let Some(removed) = self.templates.remove(&k) {
                self.total_template_bytes = self
                    .total_template_bytes
                    .saturating_sub(removed.encoded_len);
            }
        }
        self.template_order.retain(|k| self.templates.contains_key(k));
    }

    pub fn cancel_job(&mut self, job_id: &str) {
        if let Some(j) = self.jobs.get_mut(job_id) {
            j.cancelled = true;
            j.verified_token = None;
        }
    }

    pub fn record_commit(&mut self, job_id: &str, nonce: u64, bid: Hash384, height: u64) {
        if !self.recent_commits.contains_key(&bid) {
            while self.recent_commits.len() >= MAX_RECENT_COMMITS {
                if let Some(old) = self.commit_order.pop_front() {
                    self.recent_commits.remove(&old);
                } else {
                    break;
                }
            }
            self.commit_order.push_back(bid);
            self.recent_commits.insert(bid, height);
        }
        let key = (job_id.to_string(), nonce);
        if !self.recent_job_commits.contains_key(&key) {
            while self.recent_job_commits.len() >= MAX_RECENT_COMMITS {
                if let Some(old) = self.job_commit_order.pop_front() {
                    self.recent_job_commits.remove(&old);
                } else {
                    break;
                }
            }
            self.job_commit_order.push_back(key.clone());
            self.recent_job_commits.insert(key, (bid, height));
        }
    }

    pub fn committed_job_nonce(&self, job_id: &str, nonce: u64) -> Option<(Hash384, u64)> {
        self.recent_job_commits
            .get(&(job_id.to_string(), nonce))
            .copied()
    }

    pub fn committed_height(&self, bid: &Hash384) -> Option<u64> {
        self.recent_commits.get(bid).copied()
    }

    pub fn active_job_count(&self) -> usize {
        self.jobs.len()
    }
}

pub struct RunningMinerIpc {
    pub endpoint: String,
    task: tokio::task::JoinHandle<()>,
}

impl RunningMinerIpc {
    pub fn abort(&self) {
        self.task.abort();
    }
}

/// Starts the `node-miner-v1` local IPC server bound strictly to an OS-user-private endpoint.
pub fn start_miner_ipc_server(
    node: NodeHandle,
    endpoint: String,
    auth_token: String,
) -> Result<RunningMinerIpc, String> {
    let mut listener = IpcServerListener::bind(&endpoint).map_err(|e| e.to_string())?;
    let sem = Arc::new(Semaphore::new(MAX_IPC_CONCURRENT_CONNS));
    let manifest = ChainManifest::active_network();
    let ep_ret = endpoint.clone();

    let task = tokio::spawn(async move {
        loop {
            let Ok(mut stream) = listener.accept().await else {
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                continue;
            };
            let Ok(permit) = Arc::clone(&sem).try_acquire_owned() else {
                drop(stream);
                continue;
            };
            let node_c = node.clone();
            let tok_c = auth_token.clone();
            let m_c = manifest.clone();
            tokio::spawn(async move {
                let _permit = permit;
                let mut authed = false;
                loop {
                    let req: IpcEnvelope<NodeMinerRequest> =
                        match read_frame(&mut stream, DEFAULT_IPC_TIMEOUT).await {
                            Ok(r) => r,
                            Err(_) => break,
                        };
                    let req_id = req.req_id;
                    let resp = if !authed {
                        match req.payload {
                            NodeMinerRequest::Hello {
                                channel,
                                auth_token: provided,
                                ..
                            } if channel == CHANNEL_NODE_MINER
                                && constant_time_eq_token(&provided, &tok_c) =>
                            {
                                authed = true;
                                NodeMinerResponse::HelloAck {
                                    channel,
                                    node_session_id: node_c.node_session_id(),
                                    chain_id_hex: m_c.chain_id.to_hex(),
                                    genesis_id_hex: m_c.genesis_id.to_hex(),
                                }
                            }
                            _ => NodeMinerResponse::Error(IpcErrorPayload {
                                code: IpcErrorCode::Unauthorized,
                                message: "expected valid Hello on node-miner-v1".into(),
                            }),
                        }
                    } else {
                        handle_authed_miner_req(&node_c, req.payload).await
                    };
                    if write_frame(
                        &mut stream,
                        &IpcEnvelope::new(req_id, resp),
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

    Ok(RunningMinerIpc {
        endpoint: ep_ret,
        task,
    })
}

async fn handle_authed_miner_req(node: &NodeHandle, req: NodeMinerRequest) -> NodeMinerResponse {
    match req {
        NodeMinerRequest::Hello { .. } => NodeMinerResponse::Error(IpcErrorPayload {
            code: IpcErrorCode::BadRequest,
            message: "already authenticated".into(),
        }),
        NodeMinerRequest::Ping => NodeMinerResponse::Pong,
        NodeMinerRequest::GetNodeMiningStatus => match node.node_mining_status().await {
            Ok(s) => NodeMinerResponse::NodeMiningStatus(s),
            Err(e) => map_node_err(e),
        },
        NodeMinerRequest::GetMiningJob {
            payout_owner_hex,
            lease_secs,
            nonce_span,
        } => {
            let Ok(owner) = Hash384::from_hex(&payout_owner_hex) else {
                return NodeMinerResponse::Error(IpcErrorPayload {
                    code: IpcErrorCode::InvalidPayoutAddress,
                    message: "payout_owner_hex must be 96 hex chars".into(),
                });
            };
            match node.issue_mining_job(owner, lease_secs, nonce_span).await {
                Ok(job) => NodeMinerResponse::JobIssued(job),
                Err(e) => map_node_err(e),
            }
        }
        NodeMinerRequest::EvalSingleNonce { job_id, nonce } => {
            match node.eval_mining_single_nonce(&job_id, nonce).await {
                Ok(r) => r,
                Err(e) => map_node_err(e),
            }
        }
        NodeMinerRequest::SubmitCandidate { job_id, nonce } => {
            match node.submit_mining_candidate(&job_id, nonce).await {
                Ok(res) => NodeMinerResponse::CandidateResult(res),
                Err(e) => map_node_err(e),
            }
        }
        NodeMinerRequest::CancelJob { job_id } => {
            node.cancel_mining_job(&job_id);
            NodeMinerResponse::Ack
        }
        NodeMinerRequest::WaitEpochChange {
            known_epoch,
            timeout_ms,
        } => match node.wait_mining_epoch_change(known_epoch, timeout_ms).await {
            Ok((mining_epoch, active_height, active_tip_id, changed)) => {
                NodeMinerResponse::EpochChanged {
                    mining_epoch,
                    active_height,
                    active_tip_id,
                    changed,
                }
            }
            Err(e) => map_node_err(e),
        },
    }
}

fn map_node_err(e: NodeError) -> NodeMinerResponse {
    let (code, msg) = match &e {
        NodeError::NotReady => (IpcErrorCode::NotReady, e.to_string()),
        NodeError::Backpressure(_) => (IpcErrorCode::QuotaExceeded, e.to_string()),
        NodeError::Sync(_) => (IpcErrorCode::Syncing, e.to_string()),
        _ => (IpcErrorCode::InternalError, e.to_string()),
    };
    NodeMinerResponse::Error(IpcErrorPayload { code, message: msg })
}

impl NodeHandle {
    pub fn node_session_id(&self) -> String {
        self.mining_jobs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .node_session_id
            .clone()
    }

    pub fn cancel_mining_job(&self, job_id: &str) {
        self.mining_jobs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .cancel_job(job_id);
    }

    pub async fn wait_mining_epoch_change(
        &self,
        known_epoch: u64,
        timeout_ms: u64,
    ) -> Result<(u64, u64, String, bool), NodeError> {
        let clamped = timeout_ms.clamp(100, 30_000);
        let mut rx = self.scheduler.subscribe_mining_epoch();
        if *rx.borrow() == known_epoch {
            let _ = tokio::time::timeout(
                std::time::Duration::from_millis(clamped),
                rx.wait_for(|&e| e != known_epoch),
            )
            .await;
        }
        let mining_epoch = self.scheduler.current_mining_epoch();
        let st = self.status().await?;
        Ok((
            mining_epoch,
            st.active_tip.height,
            st.active_tip.id,
            mining_epoch != known_epoch,
        ))
    }

    pub async fn node_mining_status(&self) -> Result<NodeMiningStatusDto, NodeError> {
        let st = self.status().await?;
        let sched = self.scheduler.stats();
        let active_jobs = self
            .mining_jobs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .active_job_count();
        let branch_diverged = st
            .candidate_header_tip
            .as_ref()
            .map(|c| c.id != st.active_tip.id)
            .unwrap_or(false);
        let isolated = st.peer_count == 0;
        let syncing = branch_diverged || isolated;
        let work_ready = if st.health.schema.is_empty() {
            st.ready && !syncing
        } else {
            st.health.work_ready
        };
        let ready = st.ready && !syncing && work_ready;
        let ready_reason = if !st.ready {
            "storage_not_ready".to_string()
        } else if isolated {
            "no_connected_peers".to_string()
        } else if branch_diverged {
            "syncing_candidate_branch".to_string()
        } else if !work_ready && !st.health.stale_reason.is_empty() {
            st.health.stale_reason.clone()
        } else {
            "ready".to_string()
        };
        Ok(NodeMiningStatusDto {
            node_session_id: self.node_session_id(),
            ready,
            syncing,
            active_tip_id: st.active_tip.id,
            active_height: st.active_tip.height,
            candidate_header_height: st.candidate_header_tip.map(|c| c.height),
            mining_epoch: self.scheduler.current_mining_epoch(),
            pow_queue_depth: sched.queued_jobs,
            completed_verifications: sched.completed_verifications,
            rejected_queue_full: sched.rejected_queue_full,
            rejected_rate_limited: sched.rejected_rate_limited,
            active_jobs,
            verify_wait_p95_ms: sched.verify_wait_p95_ms,
            peer_count: st.peer_count,
            stalled: branch_diverged && sched.queued_jobs == 0,
            ready_reason,
        })
    }

    pub async fn issue_mining_job(
        &self,
        payout_owner: Hash384,
        lease_secs: u64,
        nonce_span: u64,
    ) -> Result<MiningJobDto, NodeError> {
        let st = self.status().await?;
        if !st.ready {
            return Err(NodeError::NotReady);
        }
        if let Some(cand) = st.candidate_header_tip {
            if cand.id != st.active_tip.id {
                return Err(NodeError::Sync(crate::sync::SyncError::ArchiveReplay(
                    "waiting_for_sync".into(),
                )));
            }
        }
        // Zero connected peers after previous sync is still isolation (K06).
        // Height-0 genesis bootstrap IS allowed as soon as >=1 validator peer connects.
        if st.peer_count == 0 {
            return Err(NodeError::Sync(crate::sync::SyncError::ArchiveReplay(
                "no_connected_peers".into(),
            )));
        }
        if !st.health.schema.is_empty() && !st.health.work_ready {
            return Err(NodeError::Sync(crate::sync::SyncError::ArchiveReplay(
                st.health.stale_reason.clone(),
            )));
        }
        let epoch = self.scheduler.current_mining_epoch();
        let (tpl, exp_target, tx_count, total_fees) =
            self.build_mining_template_cmd(payout_owner).await?;
        let fresh = self.status().await?;
        if !fresh.ready
            || fresh.peer_count == 0
            || fresh.active_tip.id != tpl.header.parent_id.to_hex()
            || fresh
                .candidate_header_tip
                .as_ref()
                .is_some_and(|c| c.id != fresh.active_tip.id)
            || epoch != self.scheduler.current_mining_epoch()
        {
            return Err(NodeError::NotReady);
        }
        let now_u = unix_now();
        let dto = self
            .mining_jobs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert_job_checked(
                tpl,
                exp_target,
                epoch,
                lease_secs,
                nonce_span,
                tx_count,
                total_fees.to_string(),
                now_u,
            )
            .map_err(|msg| NodeError::Sync(crate::sync::SyncError::ArchiveReplay(msg.into())))?;
        Ok(dto)
    }

    /// Evaluates **1 nonce** on Node's single global `128 MiB` scratchpad via `PowScheduler`.
    /// Pending header verification jobs always preempt between single nonces!
    pub async fn eval_mining_single_nonce(
        &self,
        job_id: &str,
        nonce: u64,
    ) -> Result<NodeMinerResponse, NodeError> {
        let (hdr, exp_target, epoch, expires_at, cancelled, in_range) = {
            let jobs = self.mining_jobs.lock().unwrap_or_else(|e| e.into_inner());
            let Some(job) = jobs.jobs.get(job_id) else {
                return Ok(NodeMinerResponse::Error(IpcErrorPayload {
                    code: IpcErrorCode::StaleJob,
                    message: "unknown or evicted job_id".into(),
                }));
            };
            (
                job.shared.template.header,
                job.expected_target,
                job.mining_epoch,
                job.expires_at_unix,
                job.cancelled,
                job.nonce_in_range(nonce),
            )
        };
        if cancelled {
            return Ok(NodeMinerResponse::Error(IpcErrorPayload {
                code: IpcErrorCode::StaleJob,
                message: "job was cancelled".into(),
            }));
        }
        if !in_range {
            return Ok(NodeMinerResponse::Error(IpcErrorPayload {
                code: IpcErrorCode::BadRequest,
                message: "nonce outside issued job range".into(),
            }));
        }
        if unix_now() > expires_at {
            return Ok(NodeMinerResponse::Error(IpcErrorPayload {
                code: IpcErrorCode::LeaseExpired,
                message: "job lease expired".into(),
            }));
        }
        if epoch != self.scheduler.current_mining_epoch() {
            return Ok(NodeMinerResponse::SingleNonceResult {
                job_id: job_id.into(),
                nonce,
                accepted: false,
                stale: true,
                verify_wait_ms: 0,
                block_id_hex: None,
            });
        }
        let manifest = ChainManifest::active_network();
        let started = Instant::now();
        let rx = match self.scheduler.enqueue_mine(
            hdr,
            exp_target,
            manifest.pow_limit,
            nonce,
            1, // STRICTLY 1 nonce per slice so verify jobs always preempt!
            epoch,
        ) {
            Ok(r) => r,
            Err(PowScheduleError::QueueFull { .. }) => {
                return Ok(NodeMinerResponse::Error(IpcErrorPayload {
                    code: IpcErrorCode::QuotaExceeded,
                    message: "PoW scheduler queue full".into(),
                }))
            }
            Err(e) => {
                return Ok(NodeMinerResponse::Error(IpcErrorPayload {
                    code: IpcErrorCode::InternalError,
                    message: e.to_string(),
                }))
            }
        };
        let res = rx.await;
        let wait_ms = started.elapsed().as_millis() as u64;
        match res {
            Ok(Ok((mined_hdr, tok))) => {
                let bid = tok.block_id();
                let mut jobs = self.mining_jobs.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(j) = jobs.jobs.get_mut(job_id) {
                    if j.mining_epoch == epoch && j.shared.template.header.parent_id == mined_hdr.parent_id
                    {
                        j.verified_token = Some((nonce, tok));
                    }
                }
                Ok(NodeMinerResponse::SingleNonceResult {
                    job_id: job_id.into(),
                    nonce,
                    accepted: true,
                    stale: false,
                    verify_wait_ms: wait_ms,
                    block_id_hex: Some(bid.to_hex()),
                })
            }
            Ok(Err(PowScheduleError::Cancelled)) => Ok(NodeMinerResponse::SingleNonceResult {
                job_id: job_id.into(),
                nonce,
                accepted: false,
                stale: true,
                verify_wait_ms: wait_ms,
                block_id_hex: None,
            }),
            Ok(Err(PowScheduleError::InvalidPow(_))) => Ok(NodeMinerResponse::SingleNonceResult {
                job_id: job_id.into(),
                nonce,
                accepted: false,
                stale: false,
                verify_wait_ms: wait_ms,
                block_id_hex: None,
            }),
            _ => Ok(NodeMinerResponse::Error(IpcErrorPayload {
                code: IpcErrorCode::InternalError,
                message: "PoW worker failed".into(),
            })),
        }
    }

    /// Commits a miner candidate ONLY after in-process Node PoW verification + epoch/parent recheck.
    /// Completely idempotent on duplicate `(job_id, nonce)` submissions!
    pub async fn submit_mining_candidate(
        &self,
        job_id: &str,
        nonce: u64,
    ) -> Result<CandidateResultDto, NodeError> {
        let (mut blk, exp_target, epoch, expires_at, cancelled, in_range, cached_tok) = {
            let jobs = self.mining_jobs.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((prev_bid, prev_h)) = jobs.committed_job_nonce(job_id, nonce) {
                return Ok(CandidateResultDto {
                    status: CandidateCommitStatus::AlreadyCommitted,
                    block_id_hex: Some(prev_bid.to_hex()),
                    height: Some(prev_h),
                    reason: Some("idempotent duplicate candidate".into()),
                });
            }
            let Some(job) = jobs.jobs.get(job_id) else {
                return Ok(CandidateResultDto {
                    status: CandidateCommitStatus::StaleJob,
                    block_id_hex: None,
                    height: None,
                    reason: Some("unknown or evicted job_id".into()),
                });
            };
            let mut blk = job.shared.template.clone();
            blk.header.nonce = nonce;
            let bid = block_id(&blk.header.encode());
            if let Some(h) = jobs.committed_height(&bid) {
                return Ok(CandidateResultDto {
                    status: CandidateCommitStatus::AlreadyCommitted,
                    block_id_hex: Some(bid.to_hex()),
                    height: Some(h),
                    reason: Some("idempotent duplicate candidate".into()),
                });
            }
            let cached = job
                .verified_token
                .as_ref()
                .filter(|(n, _)| *n == nonce)
                .map(|(_, t)| t.clone());
            (
                blk,
                job.expected_target,
                job.mining_epoch,
                job.expires_at_unix,
                job.cancelled,
                job.nonce_in_range(nonce),
                cached,
            )
        };

        let bid = block_id(&blk.header.encode());
        let fresh = self.status().await?;
        if !fresh.ready
            || fresh.peer_count == 0
            || fresh.active_tip.id != blk.header.parent_id.to_hex()
            || fresh
                .candidate_header_tip
                .as_ref()
                .is_some_and(|c| c.id != fresh.active_tip.id)
        {
            return Ok(CandidateResultDto {
                status: CandidateCommitStatus::StaleJob,
                block_id_hex: Some(bid.to_hex()),
                height: None,
                reason: Some("node offline or tip changed".into()),
            });
        }
        if cancelled {
            return Ok(CandidateResultDto {
                status: CandidateCommitStatus::StaleJob,
                block_id_hex: Some(bid.to_hex()),
                height: None,
                reason: Some("job was cancelled".into()),
            });
        }
        if !in_range {
            return Ok(CandidateResultDto {
                status: CandidateCommitStatus::StaleJob,
                block_id_hex: Some(bid.to_hex()),
                height: None,
                reason: Some("nonce outside issued job range".into()),
            });
        }
        if unix_now() > expires_at {
            return Ok(CandidateResultDto {
                status: CandidateCommitStatus::LeaseExpired,
                block_id_hex: Some(bid.to_hex()),
                height: None,
                reason: Some("job lease expired".into()),
            });
        }
        if epoch != self.scheduler.current_mining_epoch() {
            return Ok(CandidateResultDto {
                status: CandidateCommitStatus::StaleJob,
                block_id_hex: Some(bid.to_hex()),
                height: None,
                reason: Some("mining_epoch changed".into()),
            });
        }

        // Verify inside Node's own PowScheduler if no matching in-process token exists.
        // NEVER trusts any claim or token from the external miner process!
        let manifest = ChainManifest::active_network();
        let tok = if let Some(t) = cached_tok {
            if t.header() == &blk.header && t.expected_target() == exp_target {
                t
            } else {
                match self
                    .scheduler
                    .verify_header(
                        blk.header,
                        exp_target,
                        manifest.pow_limit,
                        manifest.chain_id,
                        PowPriority::SyncActive,
                        None,
                    )
                    .await
                {
                    Ok(t2) => t2,
                    Err(_) => {
                        return Ok(CandidateResultDto {
                            status: CandidateCommitStatus::RejectedInvalidPow,
                            block_id_hex: Some(bid.to_hex()),
                            height: None,
                            reason: Some("node PoW verification rejected candidate".into()),
                        })
                    }
                }
            }
        } else {
            match self
                .scheduler
                .verify_header(
                    blk.header,
                    exp_target,
                    manifest.pow_limit,
                    manifest.chain_id,
                    PowPriority::SyncActive,
                    None,
                )
                .await
            {
                Ok(t2) => t2,
                Err(_) => {
                    return Ok(CandidateResultDto {
                        status: CandidateCommitStatus::RejectedInvalidPow,
                        block_id_hex: Some(bid.to_hex()),
                        height: None,
                        reason: Some("node PoW verification rejected candidate".into()),
                    })
                }
            }
        };

        // Re-check lease + epoch + parent + commit atomically inside StoreActor
        blk.header = *tok.header();
        let hdr_to_bcast: BlockHeader = blk.header;
        let commit_h = blk.header.height;
        let committed = self.commit_mined_block_cmd(blk, epoch, expires_at).await?;
        if !committed {
            let already = self
                .mining_jobs
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .committed_height(&bid);
            if let Some(h) = already {
                return Ok(CandidateResultDto {
                    status: CandidateCommitStatus::AlreadyCommitted,
                    block_id_hex: Some(bid.to_hex()),
                    height: Some(h),
                    reason: Some("idempotent duplicate candidate".into()),
                });
            }
            let status = if unix_now() > expires_at {
                CandidateCommitStatus::LeaseExpired
            } else {
                CandidateCommitStatus::StaleJob
            };
            return Ok(CandidateResultDto {
                status,
                block_id_hex: Some(bid.to_hex()),
                height: None,
                reason: Some(if status == CandidateCommitStatus::LeaseExpired {
                    "job lease expired before commit".into()
                } else {
                    "active tip moved before commit".into()
                }),
            });
        }

        let new_epoch = self.scheduler.current_mining_epoch();
        {
            let mut jobs = self.mining_jobs.lock().unwrap_or_else(|e| e.into_inner());
            jobs.record_commit(job_id, nonce, bid, commit_h);
            jobs.invalidate_stale_epoch(new_epoch);
        }
        self.broadcast_header(hdr_to_bcast);
        Ok(CandidateResultDto {
            status: CandidateCommitStatus::Committed,
            block_id_hex: Some(bid.to_hex()),
            height: Some(commit_h),
            reason: None,
        })
    }
}

pub(crate) fn new_mining_job_store() -> Arc<Mutex<MiningJobStore>> {
    Arc::new(Mutex::new(MiningJobStore::new()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use upow_primitives::{CoinbaseBody, Hash256, Transaction, TxBody, TxOutput, TxWitness};

    #[test]
    fn k09_k10_20_concurrent_leases_no_fifo_eviction_and_u128_nonce_bounds() {
        let mut store = MiningJobStore::new();
        let cb = Transaction {
            body: TxBody::Coinbase(CoinbaseBody {
                version: 1,
                chain_id: Hash256::ZERO,
                height: 1,
                parent_id: Hash384::ZERO,
                claimed_subsidy: 100,
                claimed_fee: 0,
                extra_nonce: 0,
                outputs: vec![TxOutput {
                    amount: 100,
                    owner: Hash384([2; 48]),
                }],
            }),
            witness: TxWitness {
                groups: vec![],
                extended: vec![],
            },
        };
        let hdr = BlockHeader {
            version: 1,
            chain_id: Hash256::ZERO,
            parent_id: Hash384::ZERO,
            height: 1,
            timestamp: 1_800_000_000,
            target: Target256::DAA_BASE_TARGET,
            tx_root: Hash384::ZERO,
            witness_root: Hash384::ZERO,
            nonce: 0,
        };
        let tpl = Block {
            header: hdr,
            transactions: vec![cb],
        };
        let mut ids = Vec::new();
        for _ in 0..32 {
            let dto = store
                .insert_job_checked(tpl.clone(), Target256::DAA_BASE_TARGET, 1, 30, 64, 1, "0".into(), 1000)
                .unwrap();
            assert_eq!(dto.schema_version, 2);
            assert_eq!(dto.nonce_start_str, dto.nonce_start.to_string());
            ids.push(dto.job_id);
        }
        // None of the 32 valid leases were evicted!
        assert_eq!(store.jobs.len(), 32);
        for id in &ids {
            assert!(store.jobs.contains_key(id));
        }
        // Only 1 shared immutable template created for identical `(epoch, coinbase, tx_root)`.
        assert_eq!(store.templates.len(), 1);
    }

    #[test]
    fn template_cache_separates_distinct_tx_roots() {
        let mut store = MiningJobStore::new();
        let cb = Transaction {
            body: TxBody::Coinbase(CoinbaseBody {
                version: 1,
                chain_id: Hash256::ZERO,
                height: 1,
                parent_id: Hash384::ZERO,
                claimed_subsidy: 100,
                claimed_fee: 0,
                extra_nonce: 0,
                outputs: vec![TxOutput {
                    amount: 100,
                    owner: Hash384([2; 48]),
                }],
            }),
            witness: TxWitness {
                groups: vec![],
                extended: vec![],
            },
        };
        let hdr_empty = BlockHeader {
            version: 1,
            chain_id: Hash256::ZERO,
            parent_id: Hash384::ZERO,
            height: 1,
            timestamp: 1_800_000_000,
            target: Target256::DAA_BASE_TARGET,
            tx_root: Hash384::ZERO,
            witness_root: Hash384::ZERO,
            nonce: 0,
        };
        let mut hdr_with_tx = hdr_empty;
        hdr_with_tx.tx_root = Hash384([7; 48]);

        let tpl_empty = Block {
            header: hdr_empty,
            transactions: vec![cb.clone()],
        };
        let tpl_with_tx = Block {
            header: hdr_with_tx,
            transactions: vec![cb],
        };

        let _ = store
            .insert_job_checked(tpl_empty, Target256::DAA_BASE_TARGET, 1, 20, 64, 1, "0".into(), 1000)
            .unwrap();
        let _ = store
            .insert_job_checked(tpl_with_tx, Target256::DAA_BASE_TARGET, 1, 20, 64, 2, "1".into(), 1000)
            .unwrap();

        assert_eq!(store.templates.len(), 2);
        assert_eq!(store.jobs.len(), 2);
    }
}
