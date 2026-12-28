#![forbid(unsafe_code)]

//! OS-user-private versioned local IPC (`UPI1`) for U-PoW Phase 8.5.

pub mod protocol;
pub mod transport;

pub use protocol::{
    CandidateCommitStatus, CandidateResultDto, IpcEnvelope, IpcErrorCode, IpcErrorPayload,
    MinerCtrlRequest, MinerCtrlResponse, MinerState, MinerTelemetry, MiningJobDto, MiningMode,
    NodeMinerRequest, NodeMinerResponse, NodeMiningStatusDto, CHANNEL_MINER_CTRL,
    CHANNEL_NODE_MINER, IPC_MAGIC, IPC_PROTOCOL_VERSION, MAX_IPC_FRAME_BYTES,
};
pub use transport::{
    connect, constant_time_eq_token, generate_ipc_token, read_frame, read_token_file,
    validate_endpoint, write_frame, write_token_file_noclobber, IpcServerListener,
    IpcTransportError, DEFAULT_IPC_TIMEOUT, MAX_IPC_CONCURRENT_CONNS, WINDOWS_PIPE_PREFIX,
};
