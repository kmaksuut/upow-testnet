#![forbid(unsafe_code)]

//! Local offline ML-DSA-44 wallet, Bech32m addresses, encrypted Argon2id + AES-256-GCM keystore,
//! versioned v2 transfer planner (`Send` / `MultiSend` / `Burn` / Coin Control / Simulation / Max),
//! durable `TxJournal` reservations, network-scoped `AddressBook`, and single-party Multisig,
//! Timelock, and bilateral L2 Channel protocols (`UPOW-TESTNET-2`).

pub mod address;
pub mod channel;
pub mod contacts;
pub mod journal;
pub mod keystore;
pub mod multisig;
pub mod receipt;
pub mod timelock;
pub mod transfer;

pub use address::{
    decode_owner_address, encode_owner_address, AddressError, AddressNetwork, ADDRESS_VERSION_V1,
    MAX_BECH32M_ADDR_LEN,
};
pub use channel::{
    ChannelAccept, ChannelInvite, ChannelPhase, ChannelRecord, CommitmentState, LocalChannelNode,
    RevocationRecord, WatchtowerEntry, WatchtowerState,
};
pub use contacts::{AddressBook, ContactEntry, ContactError};
pub use journal::{
    JournalEntry, JournalError, JournalTxState, ReservedOutpoint, TxJournal,
    JOURNAL_SCHEMA_VERSION, UNCONFIRMED_CHANGE_BLOCKER_MSG,
};
pub use keystore::{
    backup_keystore_noclobber, restore_keystore_noclobber, EncryptedKeystoreFile, KdfParams,
    KeystoreError, WalletKeystore, DEFAULT_ARGON2ID_M_KIB, DEFAULT_ARGON2ID_P_LANES,
    DEFAULT_ARGON2ID_T_COST, KEYSTORE_FORMAT_VERSION, KEYSTORE_MAGIC, RECOVERY_CODE_PREFIX,
};
pub use multisig::{
    create_multisig_proposal, merge_multisig_proposal, sign_multisig_proposal, MultisigDescriptor,
    MultisigOutputSpec, MultisigProposal, PartialSignature,
};
pub use timelock::{TimelockDescriptor, TimelockEligibility};
pub use transfer::{
    compute_balance, compute_max_plan, csv_safe_cell, effective_min_fee, export_history_csv,
    format_upow_atomic, framed_v1_tx_len, parse_upow_atomic, parse_upow_atomic_locale,
    prepare_plan_v2, prepare_transfer_plan, sign_transfer_plan, simulate_plan,
    simulate_plan_with_context, AmountLocale, HistoryCsvRow, MaxTransferEstimate, PlanInput,
    PlanIntent, PlanOutput, SignedTransferPacket, SimulationContext, SimulationReport,
    TransferError, UnsignedTransferPlan, WalletBalance, PLAN_SCHEMA_VERSION_V2,
};
