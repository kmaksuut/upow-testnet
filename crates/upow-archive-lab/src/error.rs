//! Error hierarchy for the isolated Phase 8.9.4 experimental archive prototype.

use thiserror::Error;
use upow_consensus::ConsensusError;
use upow_pow::PowError;
use upow_primitives::CodecError;
use upow_storage::StorageError;

#[derive(Debug, Error)]
pub enum ArchiveError {
    #[error("output path overlaps protected or source path: {0}")]
    OverlappingPaths(String),
    #[error("network or chain identity mismatch: {0}")]
    NetworkMismatch(String),
    #[error("bad archive/segment magic bytes")]
    BadMagic,
    #[error("unsupported format version: {0}")]
    UnsupportedVersion(u32),
    #[error("unsupported segment mode: {0}")]
    UnsupportedMode(u8),
    #[error("truncated frame (needed {needed}, available {available})")]
    TruncatedFrame { needed: usize, available: usize },
    #[error("trailing unexpected bytes: {0}")]
    TrailingBytes(usize),
    #[error("arithmetic overflow while validating {0}")]
    ArithmeticOverflow(&'static str),
    #[error("overlapping or out-of-bounds offset in seek directory: {0}")]
    OffsetOverlap(String),
    #[error("invalid dictionary or stream reference: {0}")]
    InvalidReference(String),
    #[error("decompression limit exceeded (max {max}, got {got})")]
    DecompressionLimitExceeded { max: usize, got: usize },
    #[error("checksum mismatch: {0}")]
    ChecksumMismatch(String),
    #[error("mixed generation between manifest ({manifest_gen}) and index ({index_gen})")]
    MixedGenerationIndex { manifest_gen: u64, index_gen: u64 },
    #[error("read-only media or handle: {0}")]
    ReadOnlyMedia(String),
    #[error("simulated or real disk full: {0}")]
    DiskFull(String),
    #[error("not found: {0}")]
    NotFound(String),
    #[error("invalid archive argument: {0}")]
    InvalidArg(String),
    #[error("failpoint triggered at {0}")]
    FailpointTriggered(String),
    #[error("corrupt archive metadata: {0}")]
    Corruption(String),
    #[error("codec error: {0}")]
    Codec(#[from] CodecError),
    #[error("consensus error: {0}")]
    Consensus(#[from] ConsensusError),
    #[error("PoW error: {0}")]
    Pow(#[from] PowError),
    #[error("storage error: {0}")]
    Storage(#[from] StorageError),
    #[error("SQLite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("compression codec error: {0}")]
    Zstd(String),
}
