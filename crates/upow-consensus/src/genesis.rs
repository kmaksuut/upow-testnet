//! Genesis for the selected chain identity and timestamp.

use upow_crypto::{block_id, tx_merkle_root, witness_merkle_root};
use upow_primitives::{
    Block, BlockHeader, Hash256, Hash384, Target256, DEVNET_CHAIN_ID_BYTES, GENESIS_TIMESTAMP,
    PROTOCOL_VERSION,
};

pub fn devnet_genesis_block() -> Block {
    let header = BlockHeader {
        version: PROTOCOL_VERSION,
        chain_id: Hash256(DEVNET_CHAIN_ID_BYTES),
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

pub fn devnet_genesis_id() -> Hash384 {
    block_id(&devnet_genesis_block().header.encode())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selected_genesis_matches_network() {
        let g = devnet_genesis_block();
        assert_eq!(g.header.chain_id, upow_crypto::chain_id_from_name(upow_primitives::NETWORK_NAME));
        assert_eq!(Block::decode(&g.encode().unwrap()).unwrap(), g);
    }

    #[cfg(not(feature = "public-testnet"))]
    #[test]
    fn genesis_matches_appendix_b_verbatim() {
        let g = devnet_genesis_block();
        let hdr_hex = hex::encode(g.header.encode());
        let expected_hdr = "010039198361bc1c67fd855770c79238f4b867bc7096378643bf82ac2935b55f21fe00000000000000000078e76800000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000d8c7d7e3d1b418511f87e8c5e162cc5103afa3cf6575a46c51e1f26804c9ea177fc7f79a0499a1eb35df8869231ffc903eba5b0b0e6e2851efd3bc38e963a0c4bf2fbc0cf3c19e519d1cc6c93b6db093c8c92976694ab3fcb2098c068c699ef20fffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff0000000000000000";
        assert_eq!(hdr_hex, expected_hdr);
        assert_eq!(
            devnet_genesis_id().to_hex(),
            "c583246085505788168a2c1bfcefb6ae4ec595dc870597887d28c07f38fb7ae1c813360249407898a6004e68883d33da"
        );
        let blk_bytes = g.encode().unwrap();
        assert_eq!(blk_bytes.len(), 238); // 234 header + LE32(0)
        assert_eq!(&blk_bytes[234..], &[0, 0, 0, 0]);
        assert_eq!(Block::decode(&blk_bytes).unwrap(), g);
    }
}
