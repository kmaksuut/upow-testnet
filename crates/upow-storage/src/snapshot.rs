//! Diagnostic UTXO dump (`UPOWSNAP` v1).
//!
//! IMPORTANT:
//! - Block headers in `UPOW-TESTNET-1` do NOT carry a consensus UTXO root.
//! - Therefore, `UPOWSNAP` v1 CANNOT restore an active full-validation node (synthetic
//!   zero-headers are permanently forbidden).
//! - Use `create_local_backup_v2` / `restore_local_backup_v2` for consistent local backups.
//! - `inspect_diagnostic_dump_v1` performs strict bounds checking with zero panics and
//!   returns `SnapshotInspection` strictly for diagnostic/quarantine inspection.

use std::fs::File;
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::Path;

use sha3::{Digest, Sha3_384};
use upow_consensus::{
    cumulative_subsidy_through_u128, ChainManifest, DaaClockState, StateFingerprintHasher,
    TipInfo, UtxoRecord,
};
use upow_primitives::{
    Hash384, OutPoint, MTP_WINDOW, MAX_AMOUNT, OUTPOINT_ENCODED_LEN, U512,
};

use crate::error::{i64_to_u64, StorageError};
use crate::store::{blob_to_52, blob_to_hash384, SqliteChainStore};

pub const SNAPSHOT_MAGIC: &[u8; 8] = b"UPOWSNAP";
pub const SNAPSHOT_VERSION: u16 = 1;
pub const DIAGNOSTIC_FORMAT_SCHEMA: u32 = 1;
const RECORD_LEN: usize = OUTPOINT_ENCODED_LEN + 8 + 48 + 8 + 1; // 117 B

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SnapshotImportLimits {
    pub max_file_bytes: u64,
    pub max_utxo_count: u64,
}

impl Default for SnapshotImportLimits {
    fn default() -> Self {
        Self {
            max_file_bytes: 4 * 1024 * 1024 * 1024,
            max_utxo_count: 20_000_000,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SnapshotSummary {
    pub tip: TipInfo,
    pub total_minted: u128,
    pub total_burned: u128,
    pub utxo_count: u64,
    pub state_fingerprint: Hash384,
    pub file_bytes: u64,
    pub trust_status: &'static str,
}

struct HashWriter<'a> {
    inner: BufWriter<&'a mut File>,
    hasher: Sha3_384,
    written: u64,
}

impl<'a> HashWriter<'a> {
    fn new(file: &'a mut File) -> Self {
        Self {
            inner: BufWriter::new(file),
            hasher: Sha3_384::new(),
            written: 0,
        }
    }

    fn write_all_hashed(&mut self, bytes: &[u8]) -> Result<(), StorageError> {
        self.hasher.update(bytes);
        self.inner.write_all(bytes)?;
        self.written = self.written.saturating_add(bytes.len() as u64);
        Ok(())
    }

    fn finish_and_sync(mut self) -> Result<(Hash384, u64), StorageError> {
        let out = self.hasher.finalize();
        let mut ck = [0u8; 48];
        ck.copy_from_slice(&out);
        self.inner.write_all(&ck)?;
        self.inner.flush()?;
        let file = self.inner.into_inner().map_err(|e| e.into_error())?;
        file.sync_all()?;
        Ok((Hash384(ck), self.written + 48))
    }
}

impl SqliteChainStore {
    /// Exports a **diagnostic-only** UTXO dump (`UPOWSNAP` v1). Cannot restore an active node.
    pub fn export_diagnostic_utxo_dump(
        &self,
        out_path: &Path,
    ) -> Result<SnapshotSummary, StorageError> {
        self.ensure_usable()?;
        if let Some(parent) = out_path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        if out_path.exists() {
            return Err(StorageError::InvalidSnapshot(
                "destination dump file already exists (no-clobber)".into(),
            ));
        }

        let mut tmp = tempfile::Builder::new()
            .prefix("upow-diag-")
            .suffix(".tmp")
            .tempfile_in(out_path.parent().unwrap_or_else(|| Path::new(".")))?;
        let fp = self.compute_state_fingerprint()?;
        let recent = self.load_recent_timestamps()?;
        let utxo_count = i64_to_u64(
            self.conn
                .query_row("SELECT COUNT(*) FROM utxo", [], |r| r.get::<_, i64>(0))?,
            "utxo_count",
        )?;

        let mut hw = HashWriter::new(tmp.as_file_mut());
        hw.write_all_hashed(SNAPSHOT_MAGIC)?;
        hw.write_all_hashed(&SNAPSHOT_VERSION.to_le_bytes())?;
        hw.write_all_hashed(&DIAGNOSTIC_FORMAT_SCHEMA.to_le_bytes())?;
        hw.write_all_hashed(&self.manifest.chain_id.0)?;
        hw.write_all_hashed(&self.manifest.genesis_id.0)?;
        hw.write_all_hashed(&self.manifest.genesis_timestamp.to_le_bytes())?;
        hw.write_all_hashed(&self.manifest.pow_limit.0)?;

        hw.write_all_hashed(&self.tip.block_id.0)?;
        hw.write_all_hashed(&self.tip.height.to_le_bytes())?;
        hw.write_all_hashed(&self.tip.timestamp.to_le_bytes())?;
        hw.write_all_hashed(&self.tip.work.to_be_bytes_64())?;
        hw.write_all_hashed(&(self.total_minted as u64).to_le_bytes())?;
        hw.write_all_hashed(&(self.total_burned as u64).to_le_bytes())?;
        hw.write_all_hashed(&[recent.len() as u8])?;
        for ts in &recent {
            hw.write_all_hashed(&ts.to_le_bytes())?;
        }
        hw.write_all_hashed(&utxo_count.to_le_bytes())?;
        hw.write_all_hashed(&fp.0)?;

        let mut stmt = self.conn.prepare(
            "SELECT outpoint, amount, owner, created_height, is_coinbase
             FROM utxo ORDER BY outpoint ASC",
        )?;
        let mut rows = stmt.query([])?;
        let mut seen = 0u64;
        while let Some(r) = rows.next()? {
            let op_b: Vec<u8> = r.get(0)?;
            let op = OutPoint::from_db_key(&blob_to_52(&op_b, "utxo.outpoint")?);
            let amt = i64_to_u64(r.get(1)?, "utxo.amount")?;
            let own = blob_to_hash384(&r.get::<_, Vec<u8>>(2)?, "utxo.owner")?;
            let ch = i64_to_u64(r.get(3)?, "utxo.created_height")?;
            let cb = u8::from(r.get::<_, i64>(4)? != 0);

            hw.write_all_hashed(&op.to_bytes())?;
            hw.write_all_hashed(&amt.to_le_bytes())?;
            hw.write_all_hashed(&own.0)?;
            hw.write_all_hashed(&ch.to_le_bytes())?;
            hw.write_all_hashed(&[cb])?;
            seen += 1;
        }
        if seen != utxo_count {
            return Err(StorageError::Corruption(
                "diagnostic dump count mismatch".into(),
            ));
        }

        let (_ck, file_bytes) = hw.finish_and_sync()?;
        tmp.persist_noclobber(out_path)
            .map_err(|e| StorageError::IoOrDb(e.error.to_string()))?;
        Ok(SnapshotSummary {
            tip: self.tip.clone(),
            total_minted: self.total_minted,
            total_burned: self.total_burned,
            utxo_count,
            state_fingerprint: fp,
            file_bytes,
            trust_status: "diagnostic_dump_only_not_consensus_proof",
        })
    }
}

fn read_exact_hashed<R: Read>(
    reader: &mut R,
    hasher: &mut Sha3_384,
    buf: &mut [u8],
) -> Result<(), StorageError> {
    reader
        .read_exact(buf)
        .map_err(|_| StorageError::InvalidSnapshot("truncated diagnostic dump".into()))?;
    hasher.update(buf);
    Ok(())
}

/// Strictly validates and inspects a `UPOWSNAP` v1 diagnostic dump WITHOUT creating a DB
/// or fabricating synthetic headers (`A-02`, `A-03`, `A-04`). Zero panics on malformed input!
pub fn inspect_diagnostic_dump_v1(
    snap_path: &Path,
    expected_manifest: &ChainManifest,
    limits: SnapshotImportLimits,
) -> Result<SnapshotSummary, StorageError> {
    let f = File::open(snap_path)?;
    let meta = f.metadata()?;
    let file_bytes = meta.len();
    if file_bytes > limits.max_file_bytes {
        return Err(StorageError::InvalidSnapshot(format!(
            "dump exceeds max_file_bytes ({file_bytes} > {})",
            limits.max_file_bytes
        )));
    }
    let min_header = 8 + 2 + 4 + 32 + 48 + 8 + 32 + 48 + 8 + 8 + 64 + 8 + 8 + 1 + 8 + 8 + 48 + 48;
    if file_bytes < min_header {
        return Err(StorageError::InvalidSnapshot("dump too small".into()));
    }

    let mut r = BufReader::new(f.take(limits.max_file_bytes.saturating_add(1)));
    let mut file_hasher = Sha3_384::new();

    let mut magic = [0u8; 8];
    read_exact_hashed(&mut r, &mut file_hasher, &mut magic)?;
    if &magic != SNAPSHOT_MAGIC {
        return Err(StorageError::InvalidSnapshot("bad magic".into()));
    }
    let mut u16b = [0u8; 2];
    read_exact_hashed(&mut r, &mut file_hasher, &mut u16b)?;
    if u16::from_le_bytes(u16b) != SNAPSHOT_VERSION {
        return Err(StorageError::InvalidSnapshot(
            "unsupported snapshot version".into(),
        ));
    }
    let mut u32b = [0u8; 4];
    read_exact_hashed(&mut r, &mut file_hasher, &mut u32b)?;
    if u32::from_le_bytes(u32b) != DIAGNOSTIC_FORMAT_SCHEMA {
        return Err(StorageError::InvalidSnapshot("schema mismatch".into()));
    }

    let mut cid = [0u8; 32];
    let mut gid = [0u8; 48];
    let mut gts_b = [0u8; 8];
    let mut pl = [0u8; 32];
    read_exact_hashed(&mut r, &mut file_hasher, &mut cid)?;
    read_exact_hashed(&mut r, &mut file_hasher, &mut gid)?;
    read_exact_hashed(&mut r, &mut file_hasher, &mut gts_b)?;
    read_exact_hashed(&mut r, &mut file_hasher, &mut pl)?;
    if cid != expected_manifest.chain_id.0
        || gid != expected_manifest.genesis_id.0
        || u64::from_le_bytes(gts_b) != expected_manifest.genesis_timestamp
        || pl != expected_manifest.pow_limit.0
    {
        return Err(StorageError::NetworkMismatch);
    }

    let mut tip_id = [0u8; 48];
    let mut tip_h_b = [0u8; 8];
    let mut tip_ts_b = [0u8; 8];
    let mut tip_w_b = [0u8; 64];
    let mut minted_b = [0u8; 8];
    let mut burned_b = [0u8; 8];
    read_exact_hashed(&mut r, &mut file_hasher, &mut tip_id)?;
    read_exact_hashed(&mut r, &mut file_hasher, &mut tip_h_b)?;
    read_exact_hashed(&mut r, &mut file_hasher, &mut tip_ts_b)?;
    read_exact_hashed(&mut r, &mut file_hasher, &mut tip_w_b)?;
    read_exact_hashed(&mut r, &mut file_hasher, &mut minted_b)?;
    read_exact_hashed(&mut r, &mut file_hasher, &mut burned_b)?;
    let tip = TipInfo {
        block_id: Hash384(tip_id),
        height: u64::from_le_bytes(tip_h_b),
        timestamp: u64::from_le_bytes(tip_ts_b),
        work: U512::from_be_bytes_64(&tip_w_b),
        daa_clock: DaaClockState::GENESIS,
    };
    let total_minted = u128::from(u64::from_le_bytes(minted_b));
    let total_burned = u128::from(u64::from_le_bytes(burned_b));

    // Checked emission schedule & burned <= minted (A-04)
    let exp_minted = cumulative_subsidy_through_u128(tip.height)?;
    if total_minted != exp_minted {
        return Err(StorageError::InvalidSnapshot(format!(
            "total_minted {total_minted} != expected schedule {exp_minted}"
        )));
    }
    if total_burned > total_minted {
        return Err(StorageError::InvalidSnapshot("burned > minted".into()));
    }

    let mut mtp_len_b = [0u8; 1];
    read_exact_hashed(&mut r, &mut file_hasher, &mut mtp_len_b)?;
    let mtp_len = usize::from(mtp_len_b[0]);
    let expected_mtp_len =
        usize::try_from(tip.height.saturating_add(1).min(MTP_WINDOW as u64)).unwrap_or(MTP_WINDOW);
    if mtp_len != expected_mtp_len || mtp_len == 0 || mtp_len > MTP_WINDOW {
        return Err(StorageError::InvalidSnapshot(
            "MTP window length mismatch for tip height".into(),
        ));
    }
    let mut recent = Vec::with_capacity(mtp_len);
    for _ in 0..mtp_len {
        let mut tsb = [0u8; 8];
        read_exact_hashed(&mut r, &mut file_hasher, &mut tsb)?;
        recent.push(u64::from_le_bytes(tsb));
    }
    if recent.last().copied() != Some(tip.timestamp) {
        return Err(StorageError::InvalidSnapshot(
            "last MTP timestamp != tip.timestamp".into(),
        ));
    }

    let mut count_b = [0u8; 8];
    let mut expected_fp_b = [0u8; 48];
    read_exact_hashed(&mut r, &mut file_hasher, &mut count_b)?;
    read_exact_hashed(&mut r, &mut file_hasher, &mut expected_fp_b)?;
    let utxo_count = u64::from_le_bytes(count_b);
    if utxo_count > limits.max_utxo_count {
        return Err(StorageError::InvalidSnapshot(format!(
            "utxo_count exceeds limit ({utxo_count} > {})",
            limits.max_utxo_count
        )));
    }

    // Exact file length check BEFORE reading records (checked arithmetic, zero overflow!)
    let header_len = 8u64
        + 2
        + 4
        + 32
        + 48
        + 8
        + 32
        + 48
        + 8
        + 8
        + 64
        + 8
        + 8
        + 1
        + (mtp_len as u64)
            .checked_mul(8)
            .ok_or_else(|| StorageError::InvalidSnapshot("overflow".into()))?
        + 8
        + 48;
    let payload_len = utxo_count
        .checked_mul(RECORD_LEN as u64)
        .ok_or_else(|| StorageError::InvalidSnapshot("utxo byte length overflow".into()))?;
    let expected_total = header_len
        .checked_add(payload_len)
        .and_then(|v| v.checked_add(48))
        .ok_or_else(|| StorageError::InvalidSnapshot("total length overflow".into()))?;
    if file_bytes != expected_total {
        return Err(StorageError::InvalidSnapshot(format!(
            "exact file length mismatch ({file_bytes} != {expected_total})"
        )));
    }

    let expected_fp = Hash384(expected_fp_b);
    let mut fp_hasher = StateFingerprintHasher::new(
        expected_manifest,
        &tip,
        total_minted,
        total_burned,
        tip.daa_clock,
        &recent,
        utxo_count,
    )?;

    let mut sum_utxo: u128 = 0;
    let mut prev_db_key: Option<[u8; OUTPOINT_ENCODED_LEN]> = None;
    let mut rec_buf = [0u8; RECORD_LEN];
    for _ in 0..utxo_count {
        read_exact_hashed(&mut r, &mut file_hasher, &mut rec_buf)?;
        let mut op_b = [0u8; OUTPOINT_ENCODED_LEN];
        op_b.copy_from_slice(&rec_buf[..52]);
        let op = OutPoint::from_bytes(&op_b);
        let key = op.to_db_key();
        if let Some(prev) = prev_db_key {
            if key <= prev {
                return Err(StorageError::InvalidSnapshot(
                    "outpoints not strictly ascending (duplicate or unsorted)".into(),
                ));
            }
        }
        prev_db_key = Some(key);
        let amt = u64::from_le_bytes(rec_buf[52..60].try_into().unwrap());
        let mut own = [0u8; 48];
        own.copy_from_slice(&rec_buf[60..108]);
        let ch = u64::from_le_bytes(rec_buf[108..116].try_into().unwrap());
        let cb_byte = rec_buf[116];
        if amt == 0 || amt > MAX_AMOUNT || cb_byte > 1 {
            return Err(StorageError::InvalidSnapshot("invalid UTXO record".into()));
        }
        if ch > tip.height {
            return Err(StorageError::InvalidSnapshot(
                "UTXO created_height > tip.height".into(),
            ));
        }
        let rec = UtxoRecord {
            amount: amt,
            owner: Hash384(own),
            created_height: ch,
            is_coinbase: cb_byte == 1,
        };
        sum_utxo = sum_utxo
            .checked_add(u128::from(amt))
            .ok_or_else(|| StorageError::InvalidSnapshot("amount overflow".into()))?;
        fp_hasher.push_utxo(&op, &rec)?;
    }

    let mut trailer_ck = [0u8; 48];
    r.read_exact(&mut trailer_ck)
        .map_err(|_| StorageError::InvalidSnapshot("missing trailing checksum".into()))?;
    let mut extra = [0u8; 1];
    if r.read(&mut extra)? != 0 {
        return Err(StorageError::InvalidSnapshot(
            "trailing garbage bytes".into(),
        ));
    }

    let computed_ck = file_hasher.finalize();
    if computed_ck.as_slice() != trailer_ck {
        return Err(StorageError::InvalidSnapshot(
            "whole-file checksum mismatch".into(),
        ));
    }
    let computed_fp = fp_hasher.finalize()?;
    if computed_fp != expected_fp {
        return Err(StorageError::InvalidSnapshot(
            "state fingerprint mismatch".into(),
        ));
    }
    if sum_utxo != u128::from(total_minted - total_burned) {
        return Err(StorageError::InvalidSnapshot(
            "UTXO sum != minted - burned".into(),
        ));
    }

    Ok(SnapshotSummary {
        tip,
        total_minted,
        total_burned,
        utxo_count,
        state_fingerprint: computed_fp,
        file_bytes,
        trust_status: "untrusted_quarantined_no_header_history",
    })
}
