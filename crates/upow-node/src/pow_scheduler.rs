//! Global bounded PoW scheduler owning exactly **1** `128 MiB` `ConsensusPowScratch`
//! on a dedicated OS worker thread.
//!
//! Guarantees:
//! - Never spawns unbounded `tokio::spawn_blocking` tasks for Argon2d.
//! - Priority order: `SyncActive > CompetingHeader > LocalMining`.
//! - Per-peer token bucket + round-robin fair selection across peers at equal priority.
//! - In-flight `BlockID` deduplication (duplicate callers await the same verification).
//! - Stale local mining yields between single nonce evaluations (never inside Argon2d).
//! - Backpressure (`QueueFull`, `PeerRateLimited`, `Cancelled`) is cleanly separated from
//!   `InvalidPow` so resource limits NEVER ban honest peers or mark valid headers invalid.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use thiserror::Error;
use tokio::sync::oneshot;
use upow_crypto::block_id;
use upow_net::PeerId;
use upow_pow::{
    evaluate_consensus_header_pow, verify_consensus_header_pow, ConsensusPowScratch, PowError,
    VerifiedHeaderToken,
};
use upow_primitives::{BlockHeader, Hash256, Hash384, Target256};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PowPriority {
    LocalMining = 0,
    CompetingHeader = 1,
    SyncActive = 2,
}

#[derive(Clone, Debug)]
pub struct PowSchedulerConfig {
    /// Number of parallel Argon2d worker threads (128 MiB scratchpad each; 1..=4).
    /// Low-memory 1 GiB profile stays at 1 worker.
    pub worker_count: usize,
    pub max_queue_total: usize,
    pub max_queue_per_peer: usize,
    /// Per-peer token bucket burst capacity.
    pub peer_burst_tokens: f64,
    /// Per-peer refill rate (verifications per second).
    pub peer_refill_per_sec: f64,
}

impl PowSchedulerConfig {
    pub fn low_mem_1gib() -> Self {
        Self {
            worker_count: 1,
            max_queue_total: 256,
            max_queue_per_peer: 32,
            peer_burst_tokens: 32.0,
            peer_refill_per_sec: 16.0,
        }
    }

    pub fn balanced_2gib() -> Self {
        Self {
            worker_count: 2,
            max_queue_total: 512,
            max_queue_per_peer: 64,
            peer_burst_tokens: 64.0,
            peer_refill_per_sec: 32.0,
        }
    }

    pub fn desktop() -> Self {
        let cores = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(2);
        Self {
            worker_count: cores.clamp(1, 4),
            max_queue_total: 1024,
            max_queue_per_peer: 128,
            peer_burst_tokens: 128.0,
            peer_refill_per_sec: 64.0,
        }
    }
}

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum PowScheduleError {
    #[error("PoW verification failed: {0}")]
    InvalidPow(#[from] PowError),
    #[error("PoW scheduler queue full ({current}/{max})")]
    QueueFull { current: usize, max: usize },
    #[error("peer PoW verification quota exceeded")]
    PeerRateLimited,
    #[error("PoW job cancelled (stale epoch or shutdown)")]
    Cancelled,
    #[error("PoW worker stopped")]
    WorkerStopped,
    #[error("failed to spawn PoW worker thread: {0}")]
    SpawnFailed(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PowSchedulerStats {
    pub scratch_count: usize,
    pub queued_jobs: usize,
    pub in_flight_dedup_keys: usize,
    pub completed_verifications: u64,
    pub rejected_queue_full: u64,
    pub rejected_rate_limited: u64,
    pub coalesced_duplicates: u64,
    pub mining_attempts: u64,
    pub verify_wait_p95_ms: u64,
}

struct VerifyJob {
    header: BlockHeader,
    block_id: Hash384,
    expected_target: Target256,
    pow_limit: Target256,
    expected_chain_id: Hash256,
    priority: PowPriority,
    source_peer: Option<PeerId>,
    enqueued_at: Instant,
}

struct MineJob {
    template_header: BlockHeader,
    expected_target: Target256,
    pow_limit: Target256,
    start_nonce: u64,
    max_attempts: u64,
    epoch: u64,
    epoch_ref: Arc<AtomicU64>,
    reply: oneshot::Sender<Result<(BlockHeader, VerifiedHeaderToken), PowScheduleError>>,
}

struct PeerBucket {
    tokens: f64,
    last_refill: Instant,
}

impl PeerBucket {
    fn new(burst: f64, now: Instant) -> Self {
        Self {
            tokens: burst,
            last_refill: now,
        }
    }

    fn take(&mut self, cfg: &PowSchedulerConfig, now: Instant) -> bool {
        let elapsed = now
            .saturating_duration_since(self.last_refill)
            .as_secs_f64();
        self.tokens = (self.tokens + elapsed * cfg.peer_refill_per_sec).min(cfg.peer_burst_tokens);
        self.last_refill = now;
        if self.tokens >= 1.0 {
            self.tokens -= 1.0;
            true
        } else {
            false
        }
    }
}

type VerifyWaiter = oneshot::Sender<Result<VerifiedHeaderToken, PowScheduleError>>;
type ScratchFn = Box<dyn FnOnce(&mut ConsensusPowScratch) + Send + 'static>;
pub type MineResult = Result<(BlockHeader, VerifiedHeaderToken), PowScheduleError>;
pub type MineReceiver = oneshot::Receiver<MineResult>;

/// Bounded per-priority round-robin queues.
#[derive(Default)]
struct PriorityQueues {
    by_peer: BTreeMap<Option<PeerId>, VecDeque<Hash384>>,
    rr_order: VecDeque<Option<PeerId>>,
}

impl PriorityQueues {
    fn push(&mut self, peer: Option<PeerId>, bid: Hash384) {
        let entry = self.by_peer.entry(peer).or_default();
        if entry.is_empty() {
            self.rr_order.push_back(peer);
        }
        entry.push_back(bid);
    }

    fn pop_fair(&mut self) -> Option<Hash384> {
        while let Some(peer) = self.rr_order.pop_front() {
            if let Some(q) = self.by_peer.get_mut(&peer) {
                if let Some(bid) = q.pop_front() {
                    if q.is_empty() {
                        self.by_peer.remove(&peer);
                    } else {
                        self.rr_order.push_back(peer);
                    }
                    return Some(bid);
                }
            }
            self.by_peer.remove(&peer);
        }
        None
    }
}

const MAX_VERIFIED_CACHE_ENTRIES: usize = 2048;

type VerifiedCacheKey = ([u8; upow_primitives::HEADER_ENCODED_LEN], [u8; 32], [u8; 32], [u8; 32]);

struct SchedulerState {
    shutdown: bool,
    sync_q: PriorityQueues,
    competing_q: PriorityQueues,
    scratch_q: VecDeque<ScratchFn>,
    mine_q: VecDeque<MineJob>,
    jobs: HashMap<Hash384, VerifyJob>,
    waiters: HashMap<Hash384, Vec<VerifyWaiter>>,
    peer_queued: HashMap<PeerId, usize>,
    peer_buckets: HashMap<PeerId, PeerBucket>,
    verified_cache: HashMap<VerifiedCacheKey, VerifiedHeaderToken>,
    verified_cache_order: VecDeque<VerifiedCacheKey>,
    verified_cache_hits: u64,
    queued_count: usize,
    completed_verifications: u64,
    rejected_queue_full: u64,
    rejected_rate_limited: u64,
    coalesced_duplicates: u64,
    mining_attempts: u64,
    verify_waits_ms: VecDeque<u64>,
}

impl SchedulerState {
    fn new() -> Self {
        Self {
            shutdown: false,
            sync_q: PriorityQueues::default(),
            competing_q: PriorityQueues::default(),
            scratch_q: VecDeque::new(),
            mine_q: VecDeque::new(),
            jobs: HashMap::new(),
            waiters: HashMap::new(),
            peer_queued: HashMap::new(),
            peer_buckets: HashMap::new(),
            verified_cache: HashMap::new(),
            verified_cache_order: VecDeque::new(),
            verified_cache_hits: 0,
            queued_count: 0,
            completed_verifications: 0,
            rejected_queue_full: 0,
            rejected_rate_limited: 0,
            coalesced_duplicates: 0,
            mining_attempts: 0,
            verify_waits_ms: VecDeque::with_capacity(64),
        }
    }

    fn cache_insert(&mut self, key: VerifiedCacheKey, tok: VerifiedHeaderToken) {
        if self.verified_cache.contains_key(&key) {
            return;
        }
        while self.verified_cache.len() >= MAX_VERIFIED_CACHE_ENTRIES {
            if let Some(old) = self.verified_cache_order.pop_front() {
                self.verified_cache.remove(&old);
            } else {
                break;
            }
        }
        self.verified_cache_order.push_back(key);
        self.verified_cache.insert(key, tok);
    }

    fn pop_next_verify(&mut self) -> Option<VerifyJob> {
        let bid = self
            .sync_q
            .pop_fair()
            .or_else(|| self.competing_q.pop_fair())?;
        let job = self.jobs.remove(&bid)?;
        self.queued_count = self.queued_count.saturating_sub(1);
        if let Some(p) = job.source_peer {
            if let Some(c) = self.peer_queued.get_mut(&p) {
                *c = c.saturating_sub(1);
                if *c == 0 {
                    self.peer_queued.remove(&p);
                }
            }
        }
        Some(job)
    }

    fn has_verify_work(&self) -> bool {
        self.queued_count > 0
    }
}

struct Shared {
    cfg: PowSchedulerConfig,
    mu: Mutex<SchedulerState>,
    cv: Condvar,
    mining_epoch: Arc<AtomicU64>,
    epoch_watch: tokio::sync::watch::Sender<u64>,
    alive: AtomicBool,
}

/// Shareable handle to the adaptive multi-worker global PoW verifier pool (O02).
#[derive(Clone)]
pub struct PowScheduler {
    shared: Arc<Shared>,
    worker_count: usize,
    handles: Arc<Mutex<Vec<JoinHandle<()>>>>,
}

impl PowScheduler {
    /// Allocates `cfg.worker_count.clamp(1, 4)` `128 MiB` `ConsensusPowScratch` buffers on dedicated OS threads.
    /// Falls back gracefully to at least 1 worker if secondary scratch allocations fail under memory pressure.
    pub fn spawn(cfg: PowSchedulerConfig) -> Result<Self, PowScheduleError> {
        let want = cfg.worker_count.clamp(1, 4);
        let mut scratches = Vec::with_capacity(want);
        scratches.push(ConsensusPowScratch::try_new_pilot()?);
        for _ in 1..want {
            match ConsensusPowScratch::try_new_pilot() {
                Ok(s) => scratches.push(s),
                Err(_) => break,
            }
        }
        let actual = scratches.len();
        let (epoch_watch, _) = tokio::sync::watch::channel(0u64);
        let shared = Arc::new(Shared {
            cfg,
            mu: Mutex::new(SchedulerState::new()),
            cv: Condvar::new(),
            mining_epoch: Arc::new(AtomicU64::new(0)),
            epoch_watch,
            alive: AtomicBool::new(true),
        });
        let mut handles = Vec::with_capacity(actual);
        for (idx, scratch) in scratches.into_iter().enumerate() {
            let worker_shared = Arc::clone(&shared);
            let handle = thread::Builder::new()
                .name(format!("upow-pow-worker-{idx}"))
                .spawn(move || worker_loop(worker_shared, scratch))
                .map_err(|e| PowScheduleError::SpawnFailed(e.to_string()))?;
            handles.push(handle);
        }
        Ok(Self {
            shared,
            worker_count: actual,
            handles: Arc::new(Mutex::new(handles)),
        })
    }

    /// Cancels all in-flight and queued local mining jobs (e.g. when a new active tip commits).
    pub fn bump_mining_epoch(&self) -> u64 {
        let next = self.shared.mining_epoch.fetch_add(1, Ordering::SeqCst) + 1;
        let _ = self.shared.epoch_watch.send(next);
        self.shared.cv.notify_one();
        next
    }

    pub fn subscribe_mining_epoch(&self) -> tokio::sync::watch::Receiver<u64> {
        self.shared.epoch_watch.subscribe()
    }

    pub fn current_mining_epoch(&self) -> u64 {
        self.shared.mining_epoch.load(Ordering::SeqCst)
    }

    pub fn stats(&self) -> PowSchedulerStats {
        let st = self.shared.mu.lock().unwrap_or_else(|e| e.into_inner());
        let p95 = if st.verify_waits_ms.is_empty() {
            0
        } else {
            let mut v: Vec<u64> = st.verify_waits_ms.iter().copied().collect();
            v.sort_unstable();
            let idx = ((v.len() * 95) / 100).min(v.len() - 1);
            v[idx]
        };
        PowSchedulerStats {
            scratch_count: self.worker_count,
            queued_jobs: st.queued_count + st.mine_q.len(),
            in_flight_dedup_keys: st.waiters.len(),
            completed_verifications: st.completed_verifications,
            rejected_queue_full: st.rejected_queue_full,
            rejected_rate_limited: st.rejected_rate_limited,
            coalesced_duplicates: st.coalesced_duplicates,
            mining_attempts: st.mining_attempts,
            verify_wait_p95_ms: p95,
        }
    }

    /// Submits a header for full 128 MiB Argon2d verification with priority, quota, and dedup.
    pub fn enqueue_verify(
        &self,
        header: BlockHeader,
        expected_target: Target256,
        pow_limit: Target256,
        expected_chain_id: Hash256,
        priority: PowPriority,
        source_peer: Option<PeerId>,
    ) -> Result<oneshot::Receiver<Result<VerifiedHeaderToken, PowScheduleError>>, PowScheduleError>
    {
        if !self.shared.alive.load(Ordering::SeqCst) {
            return Err(PowScheduleError::WorkerStopped);
        }
        let bid = block_id(&header.encode());
        let cache_key: VerifiedCacheKey = (
            header.encode(),
            expected_target.0,
            pow_limit.0,
            expected_chain_id.0,
        );
        let (tx, rx) = oneshot::channel();
        let mut st = self.shared.mu.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
            return Err(PowScheduleError::WorkerStopped);
        }

        // Fast-path: bounded in-process cache hit bound to exact (header_bytes, target, pow_limit, chain_id).
        // Never accepts external tokens; callers still recheck all contextual consensus rules.
        if let Some(tok) = st.verified_cache.get(&cache_key).cloned() {
            st.verified_cache_hits = st.verified_cache_hits.saturating_add(1);
            let _ = tx.send(Ok(tok));
            return Ok(rx);
        }

        // Coalesce duplicate in-flight BlockIDs without spending extra queue quota or Argon2d work.
        if let Some(ws) = st.waiters.get_mut(&bid) {
            ws.push(tx);
            st.coalesced_duplicates = st.coalesced_duplicates.saturating_add(1);
            return Ok(rx);
        }

        if st.queued_count >= self.shared.cfg.max_queue_total {
            st.rejected_queue_full = st.rejected_queue_full.saturating_add(1);
            return Err(PowScheduleError::QueueFull {
                current: st.queued_count,
                max: self.shared.cfg.max_queue_total,
            });
        }

        if let Some(peer) = source_peer {
            let now = Instant::now();
            let bucket = st
                .peer_buckets
                .entry(peer)
                .or_insert_with(|| PeerBucket::new(self.shared.cfg.peer_burst_tokens, now));
            if !bucket.take(&self.shared.cfg, now) {
                st.rejected_rate_limited = st.rejected_rate_limited.saturating_add(1);
                return Err(PowScheduleError::PeerRateLimited);
            }
            let pq = st.peer_queued.get(&peer).copied().unwrap_or(0);
            if pq >= self.shared.cfg.max_queue_per_peer {
                st.rejected_queue_full = st.rejected_queue_full.saturating_add(1);
                return Err(PowScheduleError::QueueFull {
                    current: pq,
                    max: self.shared.cfg.max_queue_per_peer,
                });
            }
            st.peer_queued.insert(peer, pq + 1);
        }

        let job = VerifyJob {
            header,
            block_id: bid,
            expected_target,
            pow_limit,
            expected_chain_id,
            priority,
            source_peer,
            enqueued_at: Instant::now(),
        };
        match job.priority {
            PowPriority::SyncActive => st.sync_q.push(job.source_peer, bid),
            PowPriority::CompetingHeader | PowPriority::LocalMining => {
                st.competing_q.push(job.source_peer, bid)
            }
        }
        st.jobs.insert(bid, job);
        st.waiters.insert(bid, vec![tx]);
        st.queued_count += 1;
        self.shared.cv.notify_one();
        Ok(rx)
    }

    pub async fn verify_header(
        &self,
        header: BlockHeader,
        expected_target: Target256,
        pow_limit: Target256,
        expected_chain_id: Hash256,
        priority: PowPriority,
        source_peer: Option<PeerId>,
    ) -> Result<VerifiedHeaderToken, PowScheduleError> {
        let rx = self.enqueue_verify(
            header,
            expected_target,
            pow_limit,
            expected_chain_id,
            priority,
            source_peer,
        )?;
        rx.await.map_err(|_| PowScheduleError::WorkerStopped)?
    }

    /// Blocking convenience helper for synchronous storage/test paths using the same single scratch.
    pub fn verify_header_blocking(
        &self,
        header: BlockHeader,
        expected_target: Target256,
        pow_limit: Target256,
        expected_chain_id: Hash256,
        priority: PowPriority,
        source_peer: Option<PeerId>,
    ) -> Result<VerifiedHeaderToken, PowScheduleError> {
        let rx = self.enqueue_verify(
            header,
            expected_target,
            pow_limit,
            expected_chain_id,
            priority,
            source_peer,
        )?;
        rx.blocking_recv()
            .map_err(|_| PowScheduleError::WorkerStopped)?
    }

    /// Submits a local mining search (yields between single nonce attempts if verification arrives
    /// or `mining_epoch` advances). Bounded queue depth = 2.
    pub fn enqueue_mine(
        &self,
        template_header: BlockHeader,
        expected_target: Target256,
        pow_limit: Target256,
        start_nonce: u64,
        max_attempts: u64,
        epoch: u64,
    ) -> Result<MineReceiver, PowScheduleError> {
        if !self.shared.alive.load(Ordering::SeqCst) {
            return Err(PowScheduleError::WorkerStopped);
        }
        let (tx, rx) = oneshot::channel();
        let mut st = self.shared.mu.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
            return Err(PowScheduleError::WorkerStopped);
        }
        if st.mine_q.len() >= 2 {
            st.rejected_queue_full = st.rejected_queue_full.saturating_add(1);
            return Err(PowScheduleError::QueueFull {
                current: st.mine_q.len(),
                max: 2,
            });
        }
        st.mine_q.push_back(MineJob {
            template_header,
            expected_target,
            pow_limit,
            start_nonce,
            max_attempts,
            epoch,
            epoch_ref: Arc::clone(&self.shared.mining_epoch),
            reply: tx,
        });
        self.shared.cv.notify_one();
        Ok(rx)
    }

    /// Executes a short synchronous closure on the single global `128 MiB` `ConsensusPowScratch`
    /// without allocating a second scratchpad. Never invoke `StoreActor` from inside `f`.
    pub fn with_scratch_blocking<R, F>(&self, f: F) -> Result<R, PowScheduleError>
    where
        R: Send + 'static,
        F: FnOnce(&mut ConsensusPowScratch) -> R + Send + 'static,
    {
        if !self.shared.alive.load(Ordering::SeqCst) {
            return Err(PowScheduleError::WorkerStopped);
        }
        let (tx, rx) = oneshot::channel();
        let boxed: ScratchFn = Box::new(move |s| {
            let _ = tx.send(f(s));
        });
        {
            let mut st = self.shared.mu.lock().unwrap_or_else(|e| e.into_inner());
            if st.shutdown {
                return Err(PowScheduleError::WorkerStopped);
            }
            st.scratch_q.push_back(boxed);
            self.shared.cv.notify_one();
        }
        rx.blocking_recv()
            .map_err(|_| PowScheduleError::WorkerStopped)
    }

    /// Gracefully stops the worker thread and drains pending waiters.
    pub fn shutdown(&self) {
        {
            let mut st = self.shared.mu.lock().unwrap_or_else(|e| e.into_inner());
            st.shutdown = true;
            for (_, ws) in st.waiters.drain() {
                for w in ws {
                    let _ = w.send(Err(PowScheduleError::Cancelled));
                }
            }
            for m in st.mine_q.drain(..) {
                let _ = m.reply.send(Err(PowScheduleError::Cancelled));
            }
            self.shared.alive.store(false, Ordering::SeqCst);
            self.shared.cv.notify_all();
        }
        let handles: Vec<JoinHandle<()>> = self
            .handles
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain(..)
            .collect();
        for h in handles {
            let _ = h.join();
        }
    }
}

impl Drop for PowScheduler {
    fn drop(&mut self) {
        // Only shut down when the last clone is being dropped.
        if Arc::strong_count(&self.shared) == 1 {
            self.shutdown();
        }
    }
}

fn worker_loop(shared: Arc<Shared>, mut scratch: ConsensusPowScratch) {
    loop {
        enum Task {
            Scratch(ScratchFn),
            Verify(VerifyJob),
            Mine(MineJob),
            Stop,
        }
        let task = {
            let mut st = shared.mu.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if st.shutdown {
                    break Task::Stop;
                }
                if let Some(sf) = st.scratch_q.pop_front() {
                    break Task::Scratch(sf);
                }
                if let Some(vj) = st.pop_next_verify() {
                    break Task::Verify(vj);
                }
                if let Some(mj) = st.mine_q.pop_front() {
                    break Task::Mine(mj);
                }
                st = shared
                    .cv
                    .wait_timeout(st, Duration::from_millis(250))
                    .unwrap_or_else(|e| e.into_inner())
                    .0;
            }
        };

        match task {
            Task::Stop => break,
            Task::Scratch(sf) => sf(&mut scratch),
            Task::Verify(vj) => {
                let wait_ms = vj.enqueued_at.elapsed().as_millis() as u64;
                let res = verify_consensus_header_pow(
                    &vj.header,
                    &vj.expected_target,
                    &vj.pow_limit,
                    &vj.expected_chain_id,
                    &mut scratch,
                )
                .map_err(PowScheduleError::InvalidPow);

                let cache_key: VerifiedCacheKey = (
                    vj.header.encode(),
                    vj.expected_target.0,
                    vj.pow_limit.0,
                    vj.expected_chain_id.0,
                );
                let ws = {
                    let mut st = shared.mu.lock().unwrap_or_else(|e| e.into_inner());
                    if let Ok(ref tok) = res {
                        st.cache_insert(cache_key, tok.clone());
                    }
                    st.completed_verifications = st.completed_verifications.saturating_add(1);
                    if st.verify_waits_ms.len() >= 64 {
                        st.verify_waits_ms.pop_front();
                    }
                    st.verify_waits_ms.push_back(wait_ms);
                    st.waiters.remove(&vj.block_id).unwrap_or_default()
                };
                for w in ws {
                    let _ = w.send(res.clone());
                }
            }
            Task::Mine(mut mj) => {
                // Single-nonce slice: yields back to the queue if ANY verify job arrives or epoch changes!
                if mj.epoch_ref.load(Ordering::SeqCst) != mj.epoch {
                    let _ = mj.reply.send(Err(PowScheduleError::Cancelled));
                    continue;
                }
                if mj.max_attempts == 0 {
                    let _ = mj.reply.send(Err(PowScheduleError::InvalidPow(
                        PowError::PowThresholdNotMet,
                    )));
                    continue;
                }
                let mut hdr = mj.template_header;
                hdr.nonce = mj.start_nonce;
                let eval = evaluate_consensus_header_pow(
                    &hdr,
                    &mj.expected_target,
                    &mj.pow_limit,
                    &mut scratch,
                );
                {
                    let mut st = shared.mu.lock().unwrap_or_else(|e| e.into_inner());
                    st.mining_attempts = st.mining_attempts.saturating_add(1);
                }
                match eval {
                    Ok(ev) => {
                        if let Some(tok) = ev.verified_token {
                            let _ = mj.reply.send(Ok((hdr, tok)));
                        } else if mj.max_attempts == 1 {
                            let _ = mj.reply.send(Err(PowScheduleError::InvalidPow(
                                PowError::PowThresholdNotMet,
                            )));
                        } else {
                            // Re-enqueue remaining nonce range at the back so verify jobs always preempt.
                            mj.start_nonce = mj.start_nonce.wrapping_add(1);
                            mj.max_attempts -= 1;
                            let mut st = shared.mu.lock().unwrap_or_else(|e| e.into_inner());
                            if st.shutdown || mj.epoch_ref.load(Ordering::SeqCst) != mj.epoch {
                                let _ = mj.reply.send(Err(PowScheduleError::Cancelled));
                            } else if st.has_verify_work() {
                                st.mine_q.push_back(mj);
                            } else {
                                st.mine_q.push_front(mj);
                            }
                        }
                    }
                    Err(e) => {
                        let _ = mj.reply.send(Err(PowScheduleError::InvalidPow(e)));
                    }
                }
            }
        }
    }
    shared.alive.store(false, Ordering::SeqCst);
}
