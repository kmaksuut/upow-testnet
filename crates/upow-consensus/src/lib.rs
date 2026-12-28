#![forbid(unsafe_code)]

//! Deterministic consensus rules, shared transition engine, and in-memory reference ledger
//! for `UPOW-DEVNET-0.8-A`.

pub mod contracts;
pub mod difficulty;
pub mod fingerprint;
pub mod genesis;
pub mod ledger;
pub mod monetary;
pub mod next;
pub mod payment_lab;
pub mod transition;

pub use contracts::{
    AtomicSwapHtlc, ChannelConfig, ChannelSide, LightningChannel, MultisigPolicy,
    RevocationSecret, SignedCommitment, TimelockContract,
};

pub use difficulty::{
    check_local_future_drift, expected_next_target, median_time_past, FutureDriftVerdict,
};
pub use fingerprint::StateFingerprintHasher;
pub use genesis::{devnet_genesis_block, devnet_genesis_id};
#[cfg(feature = "test-harness")]
pub use ledger::sim_harness;
pub use ledger::{
    build_block_template, build_block_template_from_view,
    build_multi_output_block_template_from_view, build_signed_tx,
    split_coinbase_reward_proportional, RefChainState,
};
pub use monetary::{block_subsidy, cumulative_subsidy_through};
#[cfg(not(feature = "public-testnet"))]
pub use monetary::{
    exact_max_minted_atomic,
    NOMINAL_CAP_REMAINDER_ATOMIC,
};
pub use transition::{
    is_better_tip, plan_block_transition, precheck_block_before_pow,
    validate_normal_tx_against_view, validate_undo_preconditions, BlockUndo, BlockUtxoOverlay,
    ChainManifest, ChainReadView, ConsensusError, TipInfo, TxUndo, UtxoRecord, ValidatedBlockDelta,
    ValidatedNormalTx,
};
