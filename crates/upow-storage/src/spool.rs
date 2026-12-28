//! Bounded disk-backed block spool for streaming sync & shallow reorg (Phase 8.4A / A-08).
//! Prevents holding `512 × 8 MiB = 4 GiB` of candidate block bodies in RAM.

use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use upow_crypto::block_id;
use upow_primitives::{Block, Hash384, MAX_BLOCK_BYTES};

use crate::error::StorageError;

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
        if path.exists() {
            return Ok(());
        }
        let used = self.used_bytes();
        let next = used.saturating_add(raw.len() as u64);
        if next > self.max_bytes {
            return Err(StorageError::SpoolQuotaExceeded {
                used: next,
                limit: self.max_bytes,
            });
        }
        // Decode minimally to verify exact canonical BlockID matches `expected_id`
        let blk = Block::decode(raw)?;
        let got_id = block_id(&blk.header.encode());
        if got_id != *expected_id {
            return Err(StorageError::Corruption("spool block_id mismatch".into()));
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
        let raw = read_file_capped(&path, MAX_BLOCK_BYTES)?;
        let blk = Block::decode(&raw)?;
        let got_id = block_id(&blk.header.encode());
        if got_id != *bid {
            return Err(StorageError::Corruption(
                "spooled block bytes corrupted on disk".into(),
            ));
        }
        Ok(blk)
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
