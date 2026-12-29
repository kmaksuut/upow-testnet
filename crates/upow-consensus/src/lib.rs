#![forbid(unsafe_code)]

//! Deterministic consensus rules, shared transition engine, and in-memory reference ledger
//! for `UPOW-TESTNET-2`.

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
    advance_daa_clock, asert_target_from_delta, check_local_future_drift, daa03_reference_age,
    default_daa_max_mtp_step, expected_legacy_asert_target, expected_next_target,
    expected_next_target_daa03, expected_testnet2_target, median_time_past, DaaClockState,
    FutureDriftVerdict,
};
pub use fingerprint::StateFingerprintHasher;
pub use genesis::{pilot_genesis_block, pilot_genesis_id};

pub use ledger::{
    build_block_template, build_block_template_from_view,
    build_multi_output_block_template_from_view, build_signed_tx,
    split_coinbase_reward_proportional, RefChainState,
};
pub use monetary::{block_subsidy, cumulative_subsidy_through, cumulative_subsidy_through_u128};
#[cfg(not(feature = "public-testnet"))]
pub use monetary::{
    exact_max_minted_atomic,
    NOMINAL_CAP_REMAINDER_ATOMIC,
};
pub use next::{emission_schedule_summary, EmissionScheduleSummary};
pub use transition::{
    is_better_tip, plan_block_transition, precheck_block_before_pow,
    validate_normal_tx_against_view, validate_undo_preconditions, BlockUndo, BlockUtxoOverlay,
    ChainManifest, ChainReadView, ConsensusError, TipInfo, TxUndo, UtxoRecord, ValidatedBlockDelta,
    ValidatedNormalTx,
};
