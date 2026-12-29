//! Bounded disk-backed block spool for streaming sync & shallow reorg.
//! Prevents holding `512 × 8 MiB = 4 GiB` of candidate block bodies in RAM.

use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use upow_crypto::{block_id, tx_id, tx_merkle_root, witness_id, witness_merkle_root};
use upow_primitives::{Block, Hash384, MAX_BLOCK_BYTES};

use crate::error::StorageError;

/// Verify the complete body (block ID, tx merkle root, witness merkle root) before accepting
/// it into spool or trusting cached/retained disk bytes (K01).
pub(crate) fn check_body(blk: &Block, bid: &Hash384) -> Result<(), StorageError> {
    if block_id(&blk.header.encode()) != *bid {
        return Err(StorageError::BodyMismatch);
    }
    let mut txs = Vec::with_capacity(blk.transactions.len());
    let mut witnesses = Vec::with_capacity(blk.transactions.len());
    for tx in &blk.transactions {
        let body = tx.body.encode()?;
        let witness = tx.witness.encode_for_body(&tx.body)?;
        txs.push(tx_id(&body));
        witnesses.push(witness_id(&body, &witness));
    }
    if tx_merkle_root(&txs) != blk.header.tx_root
        || witness_merkle_root(&witnesses) != blk.header.witness_root
    {
        return Err(StorageError::BodyMismatch);
    }
    Ok(())
}

pub struct BlockSpool {
    dir: PathBuf,
    max_bytes: u64,
}

impl BlockSpool {
    pub fn open(dir: &Path, max_bytes: u64) -> Result<Self, StorageError> {
        std::fs::create_dir_all(dir)?;
        Ok(Self {
            dir: dir.to_path_buf(),
            max_bytes,
        })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn max_bytes(&self) -> u64 {
        self.max_bytes
    }

    pub fn used_bytes(&self) -> u64 {
        std::fs::read_dir(&self.dir)
            .ok()
            .into_iter()
            .flatten()
            .filter_map(|e| e.ok())
            .filter(|e| e.path().extension().and_then(|s| s.to_str()) == Some("blk"))
            .filter_map(|e| e.metadata().ok().map(|m| m.len()))
            .sum()
    }

    fn path_for(&self, bid: &Hash384) -> PathBuf {
        // Strictly derived from validated 48-byte Hash384 hex — NEVER from peer strings!
        self.dir.join(format!("{}.blk", bid.to_hex()))
    }

    pub fn put_raw(&self, expected_id: &Hash384, raw: &[u8]) -> Result<(), StorageError> {
        if raw.len() > MAX_BLOCK_BYTES {
            return Err(upow_primitives::CodecError::BlockTooLarge {
                len: raw.len(),
                max: MAX_BLOCK_BYTES,
            }
            .into());
        }
        let path = self.path_for(expected_id);
        let blk = Block::decode(raw)?;
        check_body(&blk, expected_id)?;
        if path.exists() {
            match self.read_block(expected_id) {
                Ok(_) => return Ok(()),
                Err(StorageError::BodyMismatch | StorageError::Codec(_)) => {}
                Err(e) => return Err(e),
            }
        }
        let used = self.used_bytes();
        let next = used.saturating_add(raw.len() as u64);
        if next > self.max_bytes {
            return Err(StorageError::SpoolQuotaExceeded {
                used: next,
                limit: self.max_bytes,
            });
        }

        let mut tmp = tempfile::Builder::new()
            .prefix("spool-")
            .suffix(".tmp")
            .tempfile_in(&self.dir)?;
        tmp.write_all(raw)?;
        tmp.as_file().sync_all()?;
        tmp.persist(&path)
            .map_err(|e| StorageError::IoOrDb(e.error.to_string()))?;
        Ok(())
    }

    pub fn read_block(&self, bid: &Hash384) -> Result<Block, StorageError> {
        let path = self.path_for(bid);
        let result = (|| {
            let raw = read_file_capped(&path, MAX_BLOCK_BYTES)?;
            let blk = Block::decode(&raw)?;
            check_body(&blk, bid)?;
            Ok(blk)
        })();
        if matches!(
            &result,
            Err(StorageError::BodyMismatch | StorageError::Codec(_))
        ) {
            self.remove(bid);
        }
        result
    }

    pub fn contains(&self, bid: &Hash384) -> bool {
        self.path_for(bid).exists()
    }

    pub fn remove(&self, bid: &Hash384) {
        let _ = std::fs::remove_file(self.path_for(bid));
    }

    pub fn clear(&self) {
        if let Ok(entries) = std::fs::read_dir(&self.dir) {
            for e in entries.flatten() {
                let p = e.path();
                if p.extension().and_then(|s| s.to_str()) == Some("blk") {
                    let _ = std::fs::remove_file(p);
                }
            }
        }
    }
}

/// Reads at most `max_bytes + 1` bytes from `path`; fails explicitly if oversized.
/// Never trusts filesystem metadata length alone (A-08).
pub fn read_file_capped(path: &Path, max_bytes: usize) -> Result<Vec<u8>, StorageError> {
    let f = OpenOptions::new().read(true).open(path)?;
    let cap = max_bytes.saturating_add(1) as u64;
    let mut buf = Vec::new();
    f.take(cap).read_to_end(&mut buf)?;
    if buf.len() > max_bytes {
        return Err(upow_primitives::CodecError::BlockTooLarge {
            len: buf.len(),
            max: max_bytes,
        }
        .into());
    }
    Ok(buf)
}

pub(crate) fn sha3_384_file(path: &Path) -> Result<Hash384, StorageError> {
    use sha3::{Digest, Sha3_384};
    let mut f = File::open(path)?;
    let mut hasher = Sha3_384::new();
    let mut buf = [0u8; 65_536];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let out = hasher.finalize();
    let mut b = [0u8; 48];
    b.copy_from_slice(&out);
    Ok(Hash384(b))
}

#[cfg(test)]
mod tests {
    use super::*;
    use upow_primitives::{
        BlockHeader, CoinbaseBody, Hash256, Target256, Transaction, TxBody, TxOutput, TxWitness,
    };

    #[test]
    fn k01_spool_rejects_and_deletes_corrupt_body() {
        let tmp = tempfile::tempdir().unwrap();
        let spool = BlockSpool::open(tmp.path(), 8 * 1024 * 1024).unwrap();
        let cb = Transaction {
            body: TxBody::Coinbase(CoinbaseBody {
                version: 1,
                chain_id: Hash256::ZERO,
                height: 1,
                parent_id: Hash384::ZERO,
                claimed_subsidy: 100,
                claimed_fee: 0,
                extra_nonce: 0,
                outputs: vec![TxOutput {
                    amount: 100,
                    owner: Hash384([1; 48]),
                }],
            }),
            witness: TxWitness {
                groups: vec![],
                extended: vec![],
            },
        };
        let tid = upow_crypto::tx_id(&cb.body.encode().unwrap());
        let wid = upow_crypto::witness_id(&cb.body.encode().unwrap(), &[]);
        let hdr = BlockHeader {
            version: 1,
            chain_id: Hash256::ZERO,
            parent_id: Hash384::ZERO,
            height: 1,
            timestamp: 1_800_000_000,
            target: Target256::POW_LIMIT,
            tx_root: upow_crypto::tx_merkle_root(&[tid]),
            witness_root: upow_crypto::witness_merkle_root(&[wid]),
            nonce: 0,
        };
        let bid = upow_crypto::block_id(&hdr.encode());
        let good_blk = Block {
            header: hdr,
            transactions: vec![cb],
        };
        let good_raw = good_blk.encode().unwrap();
        // Wrong body ID must fail on put_raw and NOT persist.
        let wrong_bid = Hash384([0xEE; 48]);
        assert!(matches!(
            spool.put_raw(&wrong_bid, &good_raw),
            Err(StorageError::BodyMismatch)
        ));
        assert!(!spool.contains(&wrong_bid));
        // Good body succeeds.
        spool.put_raw(&bid, &good_raw).unwrap();
        assert!(spool.contains(&bid));
        assert_eq!(spool.read_block(&bid).unwrap().transactions.len(), 1);
        // On-disk corruption is rejected and deleted on read_block.
        std::fs::write(spool.path_for(&bid), &good_raw[..good_raw.len() - 1]).unwrap();
        assert!(spool.read_block(&bid).is_err());
        assert!(!spool.contains(&bid));
    }
}
