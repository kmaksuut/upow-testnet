#![forbid(unsafe_code)]

//! Cryptographic primitives for `UPOW-DEVNET-0.8-A`:
//! - `SHA3-256` / `SHA3-384` (NIST FIPS 202 — NOT Keccak-256)
//! - Domain-separated IDs (`TxID`, `WitnessID`, `BlockID`, `Owner`, `auth_message`)
//! - Power-of-two split Merkle tree (no last-leaf duplication)
//! - Pure FIPS 204 `ML-DSA-44` wrapper (`fips204`, empty context)

pub mod mldsa;
pub mod sha256;

use sha3::{Digest, Sha3_256, Sha3_384};
use upow_primitives::{
    ByteWriter, Hash256, Hash384, HASHLOCK_ALG_SHA256, HASHLOCK_ALG_SHA3_256, HTLC_PREIMAGE_LEN,
    MERKLE_KIND_TX, MERKLE_KIND_WITNESS, OWNER_SCHEME_HTLC, OWNER_SCHEME_MLDSA44,
    OWNER_SCHEME_MULTISIG, OWNER_SCHEME_REVOCABLE_DELAY, OWNER_SCHEME_TIMELOCK, TAG_AUTH_MSG,
    TAG_BLOCK_ID, TAG_MERKLE_NODE, TAG_MERKLE_ROOT, TAG_OWNER, TAG_TX_ID, TAG_WITNESS_ID,
};

pub use mldsa::{CryptoError, MlDsa44KeyPair, MlDsa44PublicKey, MlDsa44Signature};
pub use sha256::sha256;
pub use zeroize::Zeroizing;

pub fn sha3_256(data: &[u8]) -> Hash256 {
    let mut h = Sha3_256::new();
    h.update(data);
    let out = h.finalize();
    let mut b = [0u8; 32];
    b.copy_from_slice(&out);
    Hash256(b)
}

pub fn sha3_384(data: &[u8]) -> Hash384 {
    let mut h = Sha3_384::new();
    h.update(data);
    let out = h.finalize();
    let mut b = [0u8; 48];
    b.copy_from_slice(&out);
    Hash384(b)
}

pub fn chain_id_from_name(name: &str) -> Hash256 {
    sha3_256(name.as_bytes())
}

/// `TxID = H384(0x01 || frame(body))`
pub fn tx_id(body_bytes: &[u8]) -> Hash384 {
    let mut w = ByteWriter::with_capacity(5 + body_bytes.len());
    w.write_u8(TAG_TX_ID);
    w.write_frame(body_bytes);
    sha3_384(&w.into_vec())
}

/// `WitnessID = H384(0x02 || frame(body) || frame(witness))`
pub fn witness_id(body_bytes: &[u8], witness_bytes: &[u8]) -> Hash384 {
    let mut w = ByteWriter::with_capacity(9 + body_bytes.len() + witness_bytes.len());
    w.write_u8(TAG_WITNESS_ID);
    w.write_frame(body_bytes);
    w.write_frame(witness_bytes);
    sha3_384(&w.into_vec())
}

/// `BlockID = H384(0x05 || frame(header))`
pub fn block_id(header_bytes: &[u8]) -> Hash384 {
    let mut w = ByteWriter::with_capacity(5 + header_bytes.len());
    w.write_u8(TAG_BLOCK_ID);
    w.write_frame(header_bytes);
    sha3_384(&w.into_vec())
}

/// `Owner = H384(0x06 || LE16(1) || raw_ML_DSA_44_public_key)`
pub fn owner_commitment(raw_pk: &[u8; upow_primitives::MLDSA44_PUBLIC_KEY_LEN]) -> Hash384 {
    let mut w = ByteWriter::with_capacity(3 + raw_pk.len());
    w.write_u8(TAG_OWNER);
    w.write_u16_le(OWNER_SCHEME_MLDSA44);
    w.write_bytes(raw_pk);
    sha3_384(&w.into_vec())
}

/// Computes the 32-byte HTLC hashlock digest for the chosen algorithm (`1=SHA-256`, `2=SHA3-256`).
pub fn hashlock_digest(hash_alg: u8, preimage: &[u8; HTLC_PREIMAGE_LEN]) -> Option<Hash256> {
    match hash_alg {
        HASHLOCK_ALG_SHA256 => Some(sha256(preimage)),
        HASHLOCK_ALG_SHA3_256 => Some(sha3_256(preimage)),
        _ => None,
    }
}

/// `Owner = H384(0x06 || LE16(2) || lock_mode || LE64(lock_blocks) || inner_owner[48])`
pub fn timelock_owner_commitment(
    lock_mode: u8,
    lock_blocks: u64,
    inner_owner: &Hash384,
) -> Hash384 {
    let mut w = ByteWriter::with_capacity(60);
    w.write_u8(TAG_OWNER);
    w.write_u16_le(OWNER_SCHEME_TIMELOCK);
    w.write_u8(lock_mode);
    w.write_u64_le(lock_blocks);
    w.write_bytes(&inner_owner.0);
    sha3_384(&w.into_vec())
}

/// `Owner = H384(0x06 || LE16(3) || threshold || n_u8 || member_owners[48*n])`
pub fn multisig_owner_commitment(threshold: u8, sorted_member_owners: &[Hash384]) -> Hash384 {
    let mut w = ByteWriter::with_capacity(5 + sorted_member_owners.len() * 48);
    w.write_u8(TAG_OWNER);
    w.write_u16_le(OWNER_SCHEME_MULTISIG);
    w.write_u8(threshold);
    w.write_u8(sorted_member_owners.len() as u8);
    for m in sorted_member_owners {
        w.write_bytes(&m.0);
    }
    sha3_384(&w.into_vec())
}

/// `Owner = H384(0x06 || LE16(4) || hash_alg || hashlock[32] || recipient[48] || refund[48] || lock_mode || LE64(refund_lock_blocks))`
pub fn htlc_owner_commitment(
    hash_alg: u8,
    hashlock: &Hash256,
    recipient_owner: &Hash384,
    refund_owner: &Hash384,
    lock_mode: u8,
    refund_lock_blocks: u64,
) -> Hash384 {
    let mut w = ByteWriter::with_capacity(141);
    w.write_u8(TAG_OWNER);
    w.write_u16_le(OWNER_SCHEME_HTLC);
    w.write_u8(hash_alg);
    w.write_bytes(&hashlock.0);
    w.write_bytes(&recipient_owner.0);
    w.write_bytes(&refund_owner.0);
    w.write_u8(lock_mode);
    w.write_u64_le(refund_lock_blocks);
    sha3_384(&w.into_vec())
}

/// `Owner = H384(0x06 || LE16(5) || revocation[48] || local[48] || LE64(csv_delay_blocks))`
pub fn revocable_delay_owner_commitment(
    revocation_owner: &Hash384,
    local_owner: &Hash384,
    csv_delay_blocks: u64,
) -> Hash384 {
    let mut w = ByteWriter::with_capacity(107);
    w.write_u8(TAG_OWNER);
    w.write_u16_le(OWNER_SCHEME_REVOCABLE_DELAY);
    w.write_bytes(&revocation_owner.0);
    w.write_bytes(&local_owner.0);
    w.write_u64_le(csv_delay_blocks);
    sha3_384(&w.into_vec())
}

/// Input record committed inside authorization message `msg_g` (Section 4.3).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InputRecord {
    pub amount: u64,
    pub owner: Hash384,
    pub created_height: u64,
    pub is_coinbase: bool,
}

impl InputRecord {
    pub fn encode(&self, w: &mut ByteWriter) {
        w.write_u64_le(self.amount);
        w.write_bytes(&self.owner.0);
        w.write_u64_le(self.created_height);
        w.write_u8(if self.is_coinbase { 1 } else { 0 });
    }
}

/// `msg_g = H384(0x08 || frame(body) || LE32(input_count) || r_0 || ... || r_(n-1) || LE16(g))`
pub fn auth_message(body_bytes: &[u8], records: &[InputRecord], group_index: u16) -> Hash384 {
    let mut w = ByteWriter::with_capacity(11 + body_bytes.len() + records.len() * 65);
    w.write_u8(TAG_AUTH_MSG);
    w.write_frame(body_bytes);
    w.write_u32_le(records.len() as u32);
    for rec in records {
        rec.encode(&mut w);
    }
    w.write_u16_le(group_index);
    sha3_384(&w.into_vec())
}

fn merkle_tree(kind: u8, ids: &[Hash384]) -> Hash384 {
    debug_assert!(!ids.is_empty());
    if ids.len() == 1 {
        let mut buf = [0u8; 51];
        buf[0] = TAG_MERKLE_NODE;
        buf[1] = kind;
        buf[2] = 0x00;
        buf[3..51].copy_from_slice(&ids[0].0);
        return sha3_384(&buf);
    }
    // Largest power of 2 strictly less than `ids.len()`
    let n = ids.len();
    let split = 1usize << (usize::BITS - 1 - (n - 1).leading_zeros());
    let left = merkle_tree(kind, &ids[..split]);
    let right = merkle_tree(kind, &ids[split..]);
    let mut buf = [0u8; 99];
    buf[0] = TAG_MERKLE_NODE;
    buf[1] = kind;
    buf[2] = 0x01;
    buf[3..51].copy_from_slice(&left.0);
    buf[51..99].copy_from_slice(&right.0);
    sha3_384(&buf)
}

/// Canonical domain-separated Merkle root (Section 4.5, no last-leaf duplication).
pub fn merkle_root(kind: u8, ids: &[Hash384]) -> Hash384 {
    let mut w = ByteWriter::with_capacity(6 + 48);
    w.write_u8(TAG_MERKLE_ROOT);
    w.write_u8(kind);
    w.write_u32_le(ids.len() as u32);
    if !ids.is_empty() {
        let tree = merkle_tree(kind, ids);
        w.write_bytes(&tree.0);
    }
    sha3_384(&w.into_vec())
}

pub fn tx_merkle_root(tx_ids: &[Hash384]) -> Hash384 {
    merkle_root(MERKLE_KIND_TX, tx_ids)
}

pub fn witness_merkle_root(wit_ids: &[Hash384]) -> Hash384 {
    merkle_root(MERKLE_KIND_WITNESS, wit_ids)
}

#[cfg(test)]
mod tests {
    use super::*;
    use upow_primitives::{DEVNET_CHAIN_ID_BYTES, NETWORK_NAME};

    #[test]
    fn devnet_chain_id_matches_spec() {
        assert_eq!(chain_id_from_name(NETWORK_NAME).0, DEVNET_CHAIN_ID_BYTES);
    }

    #[test]
    fn appendix_b_genesis_roots_and_id_exact() {
        let empty_tx = tx_merkle_root(&[]);
        let empty_wit = witness_merkle_root(&[]);
        assert_eq!(
            empty_tx.to_hex(),
            "d8c7d7e3d1b418511f87e8c5e162cc5103afa3cf6575a46c51e1f26804c9ea177fc7f79a0499a1eb35df8869231ffc90"
        );
        assert_eq!(
            empty_wit.to_hex(),
            "3eba5b0b0e6e2851efd3bc38e963a0c4bf2fbc0cf3c19e519d1cc6c93b6db093c8c92976694ab3fcb2098c068c699ef2"
        );
        let gen_hdr_hex = "010039198361bc1c67fd855770c79238f4b867bc7096378643bf82ac2935b55f21fe00000000000000000078e76800000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000d8c7d7e3d1b418511f87e8c5e162cc5103afa3cf6575a46c51e1f26804c9ea177fc7f79a0499a1eb35df8869231ffc903eba5b0b0e6e2851efd3bc38e963a0c4bf2fbc0cf3c19e519d1cc6c93b6db093c8c92976694ab3fcb2098c068c699ef20fffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff0000000000000000";
        let gen_bytes = hex::decode(gen_hdr_hex).unwrap();
        assert_eq!(gen_bytes.len(), 234);
        assert_eq!(
            block_id(&gen_bytes).to_hex(),
            "c583246085505788168a2c1bfcefb6ae4ec595dc870597887d28c07f38fb7ae1c813360249407898a6004e68883d33da"
        );
    }

    #[test]
    fn merkle_tree_shapes_and_domain_separation() {
        let mk = |b: u8| Hash384([b; 48]);
        let r0 = tx_merkle_root(&[]);
        let r1 = tx_merkle_root(&[mk(1)]);
        let r2 = tx_merkle_root(&[mk(1), mk(2)]);
        let r3 = tx_merkle_root(&[mk(1), mk(2), mk(3)]);
        let r4 = tx_merkle_root(&[mk(1), mk(2), mk(3), mk(4)]);
        let r5 = tx_merkle_root(&[mk(1), mk(2), mk(3), mk(4), mk(5)]);
        let r2_swap = tx_merkle_root(&[mk(2), mk(1)]);
        assert_ne!(r0, witness_merkle_root(&[]));
        assert_ne!(r1, witness_merkle_root(&[mk(1)]));
        assert_ne!(r2, r2_swap);
        assert_ne!(r3, r4);
        assert_ne!(r4, r5);
        // Odd leaf must NOT duplicate last element: r3 != r4 with last duplicated
        assert_ne!(r3, tx_merkle_root(&[mk(1), mk(2), mk(3), mk(3)]));
    }

    #[test]
    fn auth_message_binds_all_fields() {
        let body = b"tx-body";
        let r = vec![InputRecord {
            amount: 100,
            owner: Hash384([0x11; 48]),
            created_height: 5,
            is_coinbase: false,
        }];
        let base = auth_message(body, &r, 0);
        assert_ne!(base, auth_message(b"tx-bodz", &r, 0));
        assert_ne!(base, auth_message(body, &r, 1));
        let mut r_amt = r.clone();
        r_amt[0].amount = 101;
        assert_ne!(base, auth_message(body, &r_amt, 0));
        let mut r_h = r.clone();
        r_h[0].created_height = 6;
        assert_ne!(base, auth_message(body, &r_h, 0));
        let mut r_cb = r;
        r_cb[0].is_coinbase = true;
        assert_ne!(base, auth_message(body, &r_cb, 0));
    }

    #[test]
    fn owner_commitment_schemes_are_domain_separated() {
        let a = Hash384([0x11; 48]);
        let b = Hash384([0x22; 48]);
        let pre = [0x42u8; HTLC_PREIMAGE_LEN];
        let h_sha256 = hashlock_digest(HASHLOCK_ALG_SHA256, &pre).unwrap();
        let h_sha3 = hashlock_digest(HASHLOCK_ALG_SHA3_256, &pre).unwrap();
        assert_ne!(h_sha256, h_sha3);
        assert!(hashlock_digest(9, &pre).is_none());

        let o_tl_abs = timelock_owner_commitment(0, 100, &a);
        let o_tl_rel = timelock_owner_commitment(1, 100, &a);
        let o_ms = multisig_owner_commitment(1, &[a]);
        let o_htlc = htlc_owner_commitment(HASHLOCK_ALG_SHA256, &h_sha256, &a, &b, 0, 100);
        let o_htlc_3 = htlc_owner_commitment(HASHLOCK_ALG_SHA3_256, &h_sha3, &a, &b, 0, 100);
        let o_rev = revocable_delay_owner_commitment(&a, &b, 100);

        assert_ne!(o_tl_abs, o_tl_rel);
        assert_ne!(o_tl_abs, o_ms);
        assert_ne!(o_tl_abs, o_htlc);
        assert_ne!(o_tl_abs, o_rev);
        assert_ne!(o_ms, o_htlc);
        assert_ne!(o_ms, o_rev);
        assert_ne!(o_htlc, o_htlc_3);
        assert_ne!(o_htlc, o_rev);
        assert_ne!(o_rev, revocable_delay_owner_commitment(&b, &a, 100));
    }
}
