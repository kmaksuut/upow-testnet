#![forbid(unsafe_code)]

//! Local offline ML-DSA-44 wallet, Bech32m addresses, encrypted Argon2id + AES-256-GCM keystore,
//! and deterministic transfer builder (`UPOW-DEVNET-0.8-A`, Phase 8.4D).

pub mod address;
pub mod keystore;
pub mod transfer;

pub use address::{
    decode_owner_address, encode_owner_address, AddressError, AddressNetwork, ADDRESS_VERSION_V1,
    MAX_BECH32M_ADDR_LEN,
};
pub use keystore::{
    backup_keystore_noclobber, restore_keystore_noclobber, EncryptedKeystoreFile, KdfParams,
    KeystoreError, WalletKeystore, DEFAULT_ARGON2ID_M_KIB, DEFAULT_ARGON2ID_P_LANES,
    DEFAULT_ARGON2ID_T_COST, KEYSTORE_FORMAT_VERSION, KEYSTORE_MAGIC, RECOVERY_CODE_PREFIX,
};
pub use transfer::{
    compute_balance, format_upow_atomic, parse_upow_atomic, prepare_transfer_plan,
    sign_transfer_plan, PlanInput, SignedTransferPacket, TransferError, UnsignedTransferPlan,
    WalletBalance,
};
