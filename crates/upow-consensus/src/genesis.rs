//! Genesis for the selected chain identity and timestamp.

use upow_crypto::{block_id, tx_merkle_root, witness_merkle_root};
use upow_primitives::{
    Block, BlockHeader, Hash256, Hash384, Target256, ACTIVE_CHAIN_ID_BYTES, GENESIS_TIMESTAMP,
    PROTOCOL_VERSION,
};

pub fn pilot_genesis_block() -> Block {
    let header = BlockHeader {
        version: PROTOCOL_VERSION,
        chain_id: Hash256(ACTIVE_CHAIN_ID_BYTES),
        height: 0,
        timestamp: GENESIS_TIMESTAMP,
        parent_id: Hash384::ZERO,
        tx_root: tx_merkle_root(&[]),
        witness_root: witness_merkle_root(&[]),
        target: Target256::POW_LIMIT,
        nonce: 0,
    };
    Block {
        header,
        transactions: Vec::new(),
    }
}

pub fn pilot_genesis_id() -> Hash384 {
    block_id(&pilot_genesis_block().header.encode())
}
