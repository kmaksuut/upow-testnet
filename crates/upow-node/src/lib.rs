#![forbid(unsafe_code)]

//! U-PoW node orchestration, single-scratch PoW scheduler, header-first sync engine,
//! and pruned/archive serving (`UPOW-TESTNET-1`).

pub mod mining;
pub mod node;
pub mod p2pool;
pub mod pow_scheduler;
pub mod stratum;
pub mod sharechain;
pub mod sync;

pub use mining::{start_miner_ipc_server, RunningMinerIpc};
pub use upow_net::{IdentityError, NodeIdentity, PeerAuthPolicy, PeerId};
pub use p2pool::{P2PoolConfig, P2PoolEngine, P2PoolError, P2PoolStats, ShareAdmitResult, ShareRecord};
pub use stratum::{
    run_stratum_miner, scale_target, start_stratum_server, RunningStratumServer,
    StratumClientStats, StratumMsg, StratumServerConfig, VarDiffState, STRATUM_PROTOCOL_VERSION,
};

pub use node::{
    compute_sync_stage, BlockMetaView, ChainTipView, HeaderLookup, HeaderView, NodeConfig,
    NodeError, NodeEvent, NodeHandle, NodeStatusView, OwnerUtxoItem, OwnerUtxoPageView,
    RunningNode, StorageStatusView, TxStatusView, UtxoView,
};

pub use pow_scheduler::{
    PowPriority, PowScheduleError, PowScheduler, PowSchedulerConfig, PowSchedulerStats,
};
pub use sync::{
    replay_deep_reorg_from_archive, BodySyncPlan, DeferredFuturePool, HeaderAdmitOutcome,
    OrphanHeaderPool, SyncEngine, SyncError, SyncStatus, TipSummaryJson,
    DEFAULT_MAX_DEFERRED_TOTAL, DEFAULT_MAX_ORPHANS_PER_PEER, DEFAULT_MAX_ORPHANS_TOTAL,
    DEFAULT_ORPHAN_TTL,
};
