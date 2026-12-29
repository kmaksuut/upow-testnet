//! Error hierarchy separating IO/DB/corruption/lock/resource errors from
//! consensus invalidity.

use thiserror::Error;
use upow_consensus::ConsensusError;
use upow_pow::PowError;
use upow_primitives::CodecError;

use crate::failpoint::Failpoint;

/// High-level error classification used by P2P scoring & node orchestration.
/// ONLY `InvalidConsensus` proves a peer violated consensus rules;
/// storage/IO/corruption/resource errors MUST NEVER ban a peer!
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorClass {
    InvalidConsensus,
    InvalidWire,
    WrongNetworkOrVersion,
    MissingDependency,
    SoftFuture,
    StaleState,
    ResourceLimit,
    PrunedOrUnavailable,
    CorruptLocalState,
    IoOrDb,
    CommitOutcome,
}

#[derive(Debug, Error)]
pub enum StorageError {
    #[error("consensus error: {0}")]
    Consensus(#[from] ConsensusError),
    #[error("PoW error: {0}")]
    Pow(#[from] PowError),
    #[error("body does not match the requested header commitments")]
    BodyMismatch,
    #[error("codec error: {0}")]
    Codec(#[from] CodecError),
    #[error("SQLite/IO error: {0}")]
    IoOrDb(String),
    #[error("database corruption: {0}")]
    Corruption(String),
    #[error("header verification failed: {0}")]
    HeaderVerificationFailed(String),
    #[error("stale active tip/version during commit (TOCTOU guard)")]
    StaleState,
    #[error("exclusive writer lock busy on {0}")]
    WriterLockBusy(String),
    #[error("operation committed durably but in-memory publish failed; reload required: {0}")]
    CommittedReloadRequired(String),
    #[error("store poisoned after post-commit failure; call reload_authoritative_state()")]
    StorePoisonedReloadRequired,
    #[error("benchmark synthetic DB rejected by live pilot opener")]
    BenchmarkDbRejected,
    #[error("quarantined DB is read-only and cannot mine, apply, or serve as active node")]
    QuarantinedDbReadOnly,
    #[error("read-only store handle cannot mutate state")]
    ReadOnlyHandle,
    #[error("undo data pruned (required height {required_height}, pruned below {pruned_below})")]
    UndoPruned {
        required_height: u64,
        pruned_below: u64,
    },
    #[error("invalid prune horizon {requested} (minimum allowed {minimum})")]
    InvalidPruneHorizon { requested: u64, minimum: u64 },
    #[error("invalid diagnostic snapshot: {0}")]
    InvalidSnapshot(String),
    #[error("invalid backup v2: {0}")]
    BackupInvalid(String),
    #[error("spool quota exceeded ({used} > {limit} bytes)")]
    SpoolQuotaExceeded { used: u64, limit: u64 },
    #[error("schema version mismatch (expected {expected}, found {found})")]
    SchemaMismatch { expected: u32, found: u32 },
    #[error("network/genesis manifest mismatch")]
    NetworkMismatch,
    #[error("integer out of SQLite signed i64 range: {0}")]
    IntegerRange(&'static str),
    #[error("owner_utxos index is disabled on this store")]
    IndexDisabled,
    #[error("failpoint triggered: {0:?}")]
    FailpointTriggered(Failpoint),
    #[error("not found: {0}")]
    NotFound(&'static str),
}

impl StorageError {
    pub fn classify(&self) -> ErrorClass {
        match self {
            StorageError::Consensus(c) => match c {
                ConsensusError::WrongChainId | ConsensusError::WrongVersion(_) => {
                    ErrorClass::WrongNetworkOrVersion
                }
                ConsensusError::ParentMismatch | ConsensusError::MissingInput => {
                    ErrorClass::MissingDependency
                }
                ConsensusError::StateRead(_) | ConsensusError::InvalidFingerprintInput(_) => {
                    ErrorClass::CorruptLocalState
                }
                ConsensusError::EmptyMtpWindow => ErrorClass::CorruptLocalState,
                ConsensusError::Codec(_) => ErrorClass::InvalidWire,
                ConsensusError::ForkChoiceRejected | ConsensusError::EmptyReorgBranch => {
                    ErrorClass::StaleState
                }
                ConsensusError::MempoolPolicy(_) => ErrorClass::ResourceLimit,
                _ => ErrorClass::InvalidConsensus,
            },
            StorageError::Pow(p) => match p {
                PowError::WrongChainId | PowError::InvalidHeaderVersion(_) => {
                    ErrorClass::WrongNetworkOrVersion
                }
                PowError::AllocationFailed { .. } => ErrorClass::ResourceLimit,
                _ => ErrorClass::InvalidConsensus,
            },
            StorageError::BodyMismatch | StorageError::Codec(_) => ErrorClass::InvalidWire,
            StorageError::IoOrDb(_) | StorageError::WriterLockBusy(_) => ErrorClass::IoOrDb,
            StorageError::Corruption(_)
            | StorageError::HeaderVerificationFailed(_)
            | StorageError::IntegerRange(_)
            | StorageError::SchemaMismatch { .. }
            | StorageError::BenchmarkDbRejected
            | StorageError::QuarantinedDbReadOnly
            | StorageError::ReadOnlyHandle
            | StorageError::BackupInvalid(_)
            | StorageError::InvalidSnapshot(_) => ErrorClass::CorruptLocalState,
            StorageError::StaleState => ErrorClass::StaleState,
            StorageError::CommittedReloadRequired(_)
            | StorageError::StorePoisonedReloadRequired => ErrorClass::CommitOutcome,
            StorageError::UndoPruned { .. } | StorageError::NotFound(_) => {
                ErrorClass::PrunedOrUnavailable
            }
            StorageError::InvalidPruneHorizon { .. }
            | StorageError::SpoolQuotaExceeded { .. }
            | StorageError::IndexDisabled => ErrorClass::ResourceLimit,
            StorageError::NetworkMismatch => ErrorClass::WrongNetworkOrVersion,
            StorageError::FailpointTriggered(_) => ErrorClass::IoOrDb,
        }
    }
}

impl From<rusqlite::Error> for StorageError {
    fn from(e: rusqlite::Error) -> Self {
        StorageError::IoOrDb(e.to_string())
    }
}

impl From<std::io::Error> for StorageError {
    fn from(e: std::io::Error) -> Self {
        StorageError::IoOrDb(e.to_string())
    }
}

pub fn u64_to_i64(v: u64, field: &'static str) -> Result<i64, StorageError> {
    i64::try_from(v).map_err(|_| StorageError::IntegerRange(field))
}

pub fn i64_to_u64(v: i64, field: &'static str) -> Result<u64, StorageError> {
    u64::try_from(v).map_err(|_| StorageError::Corruption(format!("negative integer for {field}")))
}
