#![forbid(unsafe_code)]

//! Core constants, fixed-width byte/integer types, and canonical wire codec
//! for U-PoW profile `UPOW-TESTNET-1`.
//!
//! No `serde` or `bincode` is used for consensus serialization.

pub mod codec;
pub mod constants;
pub mod types;
pub mod u512;

pub use codec::{
    decode_tx_evidence, tx_witness_encoded_len_for_body, validate_block_structure,
    validate_coinbase_body, validate_extended_auth_group, validate_header_structure,
    validate_normal_tx_body, validate_transaction_structure, validate_tx_body,
    validate_tx_witness, validate_tx_witness_for_body, AuthGroupWitness, Block, BlockHeader,
    BlockStructuralTotals, ByteReader, ByteWriter, CodecError, CoinbaseBody, DecodedTxEvidence,
    ExtendedAuthGroup, MultisigSigEntry, NormalTxBody, OutPoint, Transaction, TxBody, TxInput,
    TxOutput, TxWitness,
};
pub use constants::*;
pub use types::{Hash256, Hash384, Target256};
pub use u512::U512;
