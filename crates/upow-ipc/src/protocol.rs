//! Versioned local IPC v1 DTOs and error taxonomy (`node-miner-v1` and `miner-ctrl-v1`).
//!
//! Security rules:
//! - All monetary/u64-sensitive fields are serialized cleanly and validated before execution.
//! - Zero wallet private keys, passphrases, or API bearer tokens ever cross either channel.
//! - Miner NEVER sends a `VerifiedHeaderToken` or verification claim to Node; only `(job_id, nonce)`.

use serde::{Deserialize, Serialize};

pub const IPC_PROTOCOL_VERSION: u16 = 1;
pub const IPC_MAGIC: &[u8; 4] = b"UPI1";
pub const MAX_IPC_FRAME_BYTES: usize = 65_536;
pub const CHANNEL_NODE_MINER: &str = "node-miner-v1";
pub const CHANNEL_MINER_CTRL: &str = "miner-ctrl-v1";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IpcErrorCode {
    NotReady,
    Syncing,
    StaleJob,
    LeaseExpired,
    QuotaExceeded,
    InvalidPayoutAddress,
    Unauthorized,
    BadRequest,
    InternalError,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IpcErrorPayload {
    pub code: IpcErrorCode,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IpcEnvelope<T> {
    pub version: u16,
    pub req_id: u64,
    pub payload: T,
}

impl<T> IpcEnvelope<T> {
    pub fn new(req_id: u64, payload: T) -> Self {
        Self {
            version: IPC_PROTOCOL_VERSION,
            req_id,
            payload,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MiningMode {
    SingleScratch,
    TwoScratch,
    MultiScratch,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MinerState {
    Idle,
    WaitingForSync,
    Running,
    Paused,
    Stopping,
    Stopped,
    Error,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MiningJobDto {
    pub job_id: String,
    pub node_session_id: String,
    #[serde(default)]
    pub schema_version: u32,
    #[serde(default)]
    pub chain_id_hex: String,
    pub parent_id_hex: String,
    pub height: u64,
    pub mining_epoch: u64,
    pub header_hex: String,
    pub expected_target_hex: String,
    #[serde(default)]
    pub share_target_hex: Option<String>,
    pub nonce_start: u64,
    pub nonce_count: u64,
    /// Lossless canonical unsigned decimal strings for JS/WASM/Android (K08).
    #[serde(default)]
    pub nonce_start_str: String,
    #[serde(default)]
    pub nonce_count_str: String,
    pub expires_at_unix: u64,
    pub issued_at_unix: u64,
    pub tx_count: usize,
    pub total_fees_atomic: String,
    /// Authenticated coinbase payout proof fields (K12).
    #[serde(default)]
    pub coinbase_tx_hex: String,
    #[serde(default)]
    pub coinbase_merkle_branch: Vec<String>,
    #[serde(default)]
    pub expected_subsidy_atomic: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeMiningStatusDto {
    pub node_session_id: String,
    pub ready: bool,
    pub syncing: bool,
    pub active_tip_id: String,
    pub active_height: u64,
    pub candidate_header_height: Option<u64>,
    pub mining_epoch: u64,
    pub pow_queue_depth: usize,
    pub completed_verifications: u64,
    pub rejected_queue_full: u64,
    pub rejected_rate_limited: u64,
    pub active_jobs: usize,
    pub verify_wait_p95_ms: u64,
    #[serde(default)]
    pub peer_count: usize,
    #[serde(default)]
    pub stalled: bool,
    #[serde(default)]
    pub ready_reason: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CandidateCommitStatus {
    Committed,
    AlreadyCommitted,
    RejectedInvalidPow,
    StaleJob,
    LeaseExpired,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CandidateResultDto {
    pub status: CandidateCommitStatus,
    pub block_id_hex: Option<String>,
    pub height: Option<u64>,
    pub reason: Option<String>,
}

/// Requests sent from Miner -> Node over `node-miner-v1`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum NodeMinerRequest {
    Hello {
        channel: String,
        auth_token: String,
        client_name: String,
    },
    Ping,
    GetNodeMiningStatus,
    GetMiningJob {
        payout_owner_hex: String,
        lease_secs: u64,
        nonce_span: u64,
    },
    EvalSingleNonce {
        job_id: String,
        nonce: u64,
    },
    SubmitCandidate {
        job_id: String,
        nonce: u64,
    },
    CancelJob {
        job_id: String,
    },
    WaitEpochChange {
        known_epoch: u64,
        timeout_ms: u64,
    },
}

/// Responses sent from Node -> Miner over `node-miner-v1`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
#[allow(clippy::large_enum_variant)]
pub enum NodeMinerResponse {
    HelloAck {
        channel: String,
        node_session_id: String,
        chain_id_hex: String,
        genesis_id_hex: String,
    },
    Pong,
    NodeMiningStatus(NodeMiningStatusDto),
    JobIssued(MiningJobDto),
    SingleNonceResult {
        job_id: String,
        nonce: u64,
        accepted: bool,
        stale: bool,
        verify_wait_ms: u64,
        block_id_hex: Option<String>,
    },
    CandidateResult(CandidateResultDto),
    EpochChanged {
        mining_epoch: u64,
        active_height: u64,
        active_tip_id: String,
        changed: bool,
    },
    Ack,
    Error(IpcErrorPayload),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MinerTelemetry {
    pub state: MinerState,
    pub pause_reason: Option<String>,
    pub mode: MiningMode,
    pub payout_address: Option<String>,
    pub scratch_count_total: u32,
    pub scratch_count_miner: u32,
    #[serde(default)]
    pub worker_threads: u32,
    pub attempts_total: u64,
    pub hashes_per_sec: f64,
    pub job_id: Option<String>,
    pub job_age_ms: u64,
    #[serde(default)]
    pub found_blocks: u64,
    pub accepted_blocks: u64,
    pub rejected_candidates: u64,
    pub stale_jobs: u64,
    pub pow_queue_depth: usize,
    pub verify_wait_p95_ms: u64,
    pub cpu_duty_pct: u8,
    pub memory_pressure: String,
    pub thermal_status: String,
    pub power_source: String,
    pub node_connected: bool,
    pub active_height: u64,
    pub last_error: Option<String>,
    pub updated_at_unix: u64,
}

/// Requests sent from CLI / Desktop -> Miner over `miner-ctrl-v1`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum MinerCtrlRequest {
    Hello {
        channel: String,
        auth_token: String,
        client_name: String,
    },
    Ping,
    GetStatus,
    StartSession {
        payout_address: String,
        mode: Option<MiningMode>,
        cpu_duty_pct: Option<u8>,
        #[serde(default)]
        threads: Option<u16>,
    },
    PauseSession {
        reason: Option<String>,
    },
    ResumeSession,
    StopSession,
}

/// Responses sent from Miner -> CLI / Desktop over `miner-ctrl-v1`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum MinerCtrlResponse {
    HelloAck {
        channel: String,
        miner_version: String,
    },
    Pong,
    Status(MinerTelemetry),
    Ack(MinerTelemetry),
    Error(IpcErrorPayload),
}
