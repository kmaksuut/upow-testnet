#![forbid(unsafe_code)]

//! Durable SQLite WAL storage engine for `UPOW-TESTNET-1`.

pub mod backup;
pub mod error;
pub mod failpoint;
pub mod headers;
pub mod lock;
pub mod prune;
pub mod reorg;
pub mod schema;
pub mod snapshot;
pub mod spool;
pub mod store;

pub use backup::{
    inspect_backup_dir, restore_local_backup_v2, BackupDirStatus, BackupManifestV2,
    RestoreTrustPolicy, BACKUP_FORMAT_VERSION,
};
pub use error::{ErrorClass, StorageError};
pub use failpoint::{FailMode, Failpoint, FailpointHook};
pub use headers::{
    StoredHeaderInfo, HEADER_STATUS_ACTIVE_VALIDATED, HEADER_STATUS_INVALID_CONSENSUS,
    HEADER_STATUS_VERIFIED,
};
pub use lock::DirWriterLock;
pub use prune::PruneStats;
pub use schema::{DbRole, StorageProfile, ValidationOrigin, MIN_PRUNE_HORIZON, SCHEMA_VERSION};
pub use snapshot::{
    inspect_diagnostic_dump_v1, SnapshotImportLimits, SnapshotSummary, SNAPSHOT_MAGIC,
    SNAPSHOT_VERSION,
};
pub use spool::{read_file_capped, BlockSpool};
pub use store::{
    compute_sqlite_files_bytes, compute_total_storage_bytes, effective_retention_mode,
    BlockMetaEntry, CheckpointStatus, OwnerHistoryEntry, SqliteChainStore, StorageStats,
    TxIndexEntry,
};
