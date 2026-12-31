#![forbid(unsafe_code)]

//! Cryptographic primitives for `UPOW-TESTNET-1`:
//! - `SHA3-256` / `SHA3-384` (NIST FIPS 202 — NOT Keccak-256)
//! - Domain-separated IDs (`TxID`, `WitnessID`, `BlockID`, `Owner`, `auth_message`)
//! - Power-of-two split Merkle tree (no last-leaf duplication)
//! - Pure FIPS 204 `ML-DSA-44` wrapper (`fips204`, empty context)

#[cfg(feature = "pq-governance")]
pub mod agility;
pub mod mldsa;
#[cfg(feature = "pq-governance")]
pub mod mldsa87;
#[cfg(feature = "pq-governance")]
pub mod release_manifest;
pub mod sha256;

use sha3::{Digest, Sha3_256, Sha3_384};
use upow_primitives::{
    ByteWriter, Hash256, Hash384, HASHLOCK_ALG_SHA256, HASHLOCK_ALG_SHA3_256, HTLC_PREIMAGE_LEN,
    MERKLE_KIND_TX, MERKLE_KIND_WITNESS, OWNER_SCHEME_HTLC, OWNER_SCHEME_MLDSA44,
    OWNER_SCHEME_MULTISIG, OWNER_SCHEME_REVOCABLE_DELAY, OWNER_SCHEME_TIMELOCK, TAG_AUTH_MSG,
    TAG_BLOCK_ID, TAG_MERKLE_NODE, TAG_MERKLE_ROOT, TAG_OWNER, TAG_TX_ID, TAG_WITNESS_ID,
};

pub use mldsa::{
    verify_mldsa44_cached, CryptoError, MlDsa44KeyPair, MlDsa44PublicKey, MlDsa44Signature,
    SigCacheKey,
};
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

/// Computes the exact sibling inclusion proof path for leaf `0` (coinbase) under
/// the canonical power-of-two split Merkle tree (ordered bottom-up from leaf to root).
pub fn tx_merkle_coinbase_branch(tx_ids: &[Hash384]) -> Vec<Hash384> {
    let mut branch = Vec::new();
    let n = tx_ids.len();
    if n <= 1 {
        return branch;
    }
    fn collect(kind: u8, ids: &[Hash384], branch: &mut Vec<Hash384>) {
        if ids.len() <= 1 {
            return;
        }
        let n = ids.len();
        let split = 1usize << (usize::BITS - 1 - (n - 1).leading_zeros());
        collect(kind, &ids[..split], branch);
        branch.push(merkle_tree(kind, &ids[split..]));
    }
    collect(MERKLE_KIND_TX, tx_ids, &mut branch);
    branch
}

/// Verifies a leaf-0 (coinbase) inclusion branch against `expected_tx_root`.
/// `tx_count` must match the total number of transactions in the block.
pub fn verify_tx_merkle_coinbase_branch(
    coinbase_txid: &Hash384,
    tx_count: u32,
    branch: &[Hash384],
    expected_tx_root: &Hash384,
) -> bool {
    if tx_count == 0 {
        return false;
    }
    let mut sizes = Vec::new();
    let mut n = tx_count as usize;
    while n > 1 {
        let split = 1usize << (usize::BITS - 1 - (n - 1).leading_zeros());
        sizes.push(n - split);
        n = split;
    }
    if branch.len() != sizes.len() {
        return false;
    }
    // Hash leaf 0
    let mut leaf = [0u8; 51];
    leaf[0] = TAG_MERKLE_NODE;
    leaf[1] = MERKLE_KIND_TX;
    leaf[2] = 0x00;
    leaf[3..51].copy_from_slice(&coinbase_txid.0);
    let mut acc = sha3_384(&leaf);
    // Combine bottom-up: `branch` was pushed post-order so `branch[0]` is lowest sibling
    for sibling in branch {
        let mut buf = [0u8; 99];
        buf[0] = TAG_MERKLE_NODE;
        buf[1] = MERKLE_KIND_TX;
        buf[2] = 0x01;
        buf[3..51].copy_from_slice(&acc.0);
        buf[51..99].copy_from_slice(&sibling.0);
        acc = sha3_384(&buf);
    }
    let mut w = ByteWriter::with_capacity(6 + 48);
    w.write_u8(TAG_MERKLE_ROOT);
    w.write_u8(MERKLE_KIND_TX);
    w.write_u32_le(tx_count);
    w.write_bytes(&acc.0);
    sha3_384(&w.into_vec()) == *expected_tx_root
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coinbase_merkle_branch_and_tamper_rejection() {
        for count in [1usize, 2, 3, 4, 5, 7, 8] {
            let leaves: Vec<Hash384> = (0..count).map(|i| Hash384([i as u8; 48])).collect();
            let root = tx_merkle_root(&leaves);
            let branch = tx_merkle_coinbase_branch(&leaves);
            assert!(verify_tx_merkle_coinbase_branch(&leaves[0], count as u32, &branch, &root));
            let tampered = Hash384([0xFF; 48]);
            assert!(!verify_tx_merkle_coinbase_branch(&tampered, count as u32, &branch, &root));
        }
    }

    #[test]
    fn mldsa44_sig_cache_hit_and_bad_sig() {
        let kp = MlDsa44KeyPair::generate().unwrap();
        let msg = b"upow-1.0.2-sig-cache-test";
        let sig = kp.sign_pure(msg).unwrap();
        let ctx = b"";
        assert!(verify_mldsa44_cached(ctx, &kp.pk, msg, &sig));
        assert!(verify_mldsa44_cached(ctx, &kp.pk, msg, &sig));
        let mut bad_bytes = sig.0;
        bad_bytes[0] ^= 0x01;
        let bad_sig = MlDsa44Signature(bad_bytes);
        assert!(!verify_mldsa44_cached(ctx, &kp.pk, msg, &bad_sig));
    }
}
