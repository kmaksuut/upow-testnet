//! Local consistent SQLite Online Backup API (`backup-v2`).
//!
//! Preserves EVERY table, canonical 234 B header, `active_chain`, `cum_work`, UTXO, counters,
//! rolling MTP, retained bodies/undos, and prune horizon. ZERO synthetic headers!
//!
//! Trust boundary:
//! - File digest alone is NOT a root of trust; restore defaults to `RestoreTrustPolicy::QuarantineOnly`.
//! - `LocallyTrustedBackup` requires an explicit user/admin-pinned `SHA3-384` digest.
//! - Quarantined DBs cannot mine, apply blocks, or serve as active validated nodes.

use std::fs::File;
use std::io::Write;
use std::path::Path;

use rusqlite::backup::Backup;
use rusqlite::{params, Connection, TransactionBehavior};
use serde::{Deserialize, Serialize};
use upow_consensus::{
    cumulative_subsidy_through_u128, ChainManifest, DaaClockState, StateFingerprintHasher,
    TipInfo, UtxoRecord,
};
use upow_crypto::block_id;
use upow_primitives::{BlockHeader, Hash384, OutPoint, Target256, MTP_WINDOW, U512};

use crate::error::{i64_to_u64, StorageError};
use crate::lock::DirWriterLock;
use crate::schema::{
    configure_connection, verify_meta_matches_manifest, DbRole, ValidationOrigin, SCHEMA_VERSION,
};
use crate::spool::sha3_384_file;
use crate::store::{blob_to_52, blob_to_64, blob_to_hash384, blob_to_u128, SqliteChainStore};
use crate::StorageProfile;

pub const BACKUP_FORMAT_VERSION: u32 = 3;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct BackupManifestV2 {
    pub format_version: u32,
    pub network_name: String,
    pub chain_id_hex: String,
    pub genesis_id_hex: String,
    pub schema_version: u32,
    pub tip_block_id_hex: String,
    pub tip_height: u64,
    pub tip_timestamp: u64,
    pub tip_work_hex: String,
    pub tip_daa_elapsed_secs: u64,
    pub tip_daa_mtp_secs: u64,
    pub state_version: u64,
    pub total_minted_atomic: String,
    pub total_burned_atomic: String,
    pub pruned_below_height: u64,
    pub state_fingerprint_hex: String,
    pub db_file_bytes: u64,
    pub db_sha3_384_hex: String,
    pub source_validation_origin: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RestoreTrustPolicy {
    /// Default safe mode: structural verification passes, marked `Quarantined` (read-only/inspection).
    QuarantineOnly,
    /// Admin explicitly asserts the backup came from a trusted local node with this exact SHA3-384.
    ExplicitLocalTrust { pinned_db_sha3_384: Hash384 },
}

impl SqliteChainStore {
    /// Creates a consistent online SQLite backup (`backup.db` + `backup.manifest.json`).
    /// Uses unique temp files (never predictable `.tmp` overwrite) and refuses untrusted sources.
    pub fn create_local_backup_v2(&self, out_dir: &Path) -> Result<BackupManifestV2, StorageError> {
        self.ensure_usable()?;
        if !self.validation_origin.may_serve_or_mine()
            || self.db_role == DbRole::BenchmarkSynthetic
            || self.db_role == DbRole::QuarantinedV1
        {
            return Err(StorageError::BackupInvalid(
                "cannot back up quarantined or synthetic benchmark DB".into(),
            ));
        }

        std::fs::create_dir_all(out_dir)?;
        let dst_db_path = out_dir.join("backup.db");
        let dst_manifest_path = out_dir.join("backup.manifest.json");
        let dst_complete_path = out_dir.join("backup.complete.json");
        if dst_db_path.exists() || dst_manifest_path.exists() || dst_complete_path.exists() {
            return Err(StorageError::BackupInvalid(
                "destination backup files already exist (no-clobber); inspect or use a fresh directory".into(),
            ));
        }

        // O20: stage BOTH backup.db and backup.manifest.json inside a staging dir, sync both,
        // publish both, and write `backup.complete.json` LAST as the durable completion marker.
        let stage_dir = tempfile::Builder::new()
            .prefix(".upow-backup-staging-")
            .tempdir_in(out_dir)?;
        let tmp_db_path = stage_dir.path().join("backup.db");

        let fp = self.compute_state_fingerprint()?;
        {
            let mut dst_conn = Connection::open(&tmp_db_path)?;
            {
                let backup = Backup::new(&self.conn, &mut dst_conn)?;
                backup.run_to_completion(64, std::time::Duration::from_millis(5), None)?;
            }
            dst_conn.execute_batch("PRAGMA journal_mode = DELETE;")?;
        }
        let db_file_bytes = std::fs::metadata(&tmp_db_path)?.len();
        let db_sha3 = sha3_384_file(&tmp_db_path)?;

        let manifest = BackupManifestV2 {
            format_version: BACKUP_FORMAT_VERSION,
            network_name: self.manifest.network_name.to_string(),
            chain_id_hex: self.manifest.chain_id.to_hex(),
            genesis_id_hex: self.manifest.genesis_id.to_hex(),
            schema_version: SCHEMA_VERSION,
            tip_block_id_hex: self.tip.block_id.to_hex(),
            tip_height: self.tip.height,
            tip_timestamp: self.tip.timestamp,
            tip_work_hex: hex::encode(self.tip.work.to_be_bytes_64()),
            tip_daa_elapsed_secs: self.tip.daa_clock.elapsed_secs,
            tip_daa_mtp_secs: self.tip.daa_clock.mtp_secs,
            state_version: self.state_version,
            total_minted_atomic: self.total_minted.to_string(),
            total_burned_atomic: self.total_burned.to_string(),
            pruned_below_height: self.pruned_below_height,
            state_fingerprint_hex: fp.to_hex(),
            db_file_bytes,
            db_sha3_384_hex: db_sha3.to_hex(),
            source_validation_origin: self.validation_origin.as_str().to_string(),
        };

        let json_bytes = serde_json::to_vec_pretty(&manifest)
            .map_err(|e| StorageError::BackupInvalid(e.to_string()))?;
        let tmp_mf_path = stage_dir.path().join("backup.manifest.json");
        {
            let mut f = File::create(&tmp_mf_path)?;
            f.write_all(&json_bytes)?;
            f.sync_all()?;
        }
        File::options()
            .read(true)
            .write(true)
            .open(&tmp_db_path)?
            .sync_all()?;

        std::fs::rename(&tmp_db_path, &dst_db_path)?;
        #[cfg(test)]
        if FAIL_AFTER_DB_RENAME.with(|c| c.get()) {
            return Err(StorageError::IoOrDb(
                "injected O20 failpoint after backup.db rename".into(),
            ));
        }
        std::fs::rename(&tmp_mf_path, &dst_manifest_path)?;

        // Write completion marker LAST so any partial pair is immediately detectable and never usable.
        let complete_bytes = serde_json::to_vec_pretty(&serde_json::json!({
            "format_version": BACKUP_FORMAT_VERSION,
            "db_sha3_384_hex": manifest.db_sha3_384_hex,
            "state_fingerprint_hex": manifest.state_fingerprint_hex,
            "tip_height": manifest.tip_height,
        }))
        .map_err(|e| StorageError::BackupInvalid(e.to_string()))?;
        let mut tmp_done = tempfile::Builder::new()
            .prefix("upow-backup-done-")
            .suffix(".tmp")
            .tempfile_in(out_dir)?;
        tmp_done.write_all(&complete_bytes)?;
        tmp_done.as_file().sync_all()?;
        tmp_done
            .persist(&dst_complete_path)
            .map_err(|e| StorageError::IoOrDb(e.error.to_string()))?;
        Ok(manifest)
    }
}

#[cfg(test)]
thread_local! {
    pub(crate) static FAIL_AFTER_DB_RENAME: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Inspection status of a backup directory distinguishing complete vs partial/interrupted (O20).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BackupDirStatus {
    Empty,
    Complete,
    IncompletePreserved { reason: String },
}

/// Checks whether `backup_dir` contains a complete, non-partial backup publication (O20).
/// Never deletes or discards incomplete files.
pub fn inspect_backup_dir(backup_dir: &Path) -> BackupDirStatus {
    let has_db = backup_dir.join("backup.db").exists();
    let has_mf = backup_dir.join("backup.manifest.json").exists();
    let has_done = backup_dir.join("backup.complete.json").exists();
    match (has_db, has_mf, has_done) {
        (false, false, false) => BackupDirStatus::Empty,
        (true, true, true) => BackupDirStatus::Complete,
        (true, true, false) => BackupDirStatus::IncompletePreserved {
            reason: "backup.db and backup.manifest.json exist without backup.complete.json marker".into(),
        },
        (true, false, _) => BackupDirStatus::IncompletePreserved {
            reason: "backup.db exists without backup.manifest.json (interrupted publication)".into(),
        },
        (false, true, _) => BackupDirStatus::IncompletePreserved {
            reason: "backup.manifest.json exists without backup.db (interrupted publication)".into(),
        },
        (false, false, true) => BackupDirStatus::IncompletePreserved {
            reason: "orphan backup.complete.json marker without backup files".into(),
        },
    }
}

/// Restores a `backup-v2` into a fresh `dest_data_dir/chain.db` with strict provenance checks.
/// Never overwrites an existing DB, never fabricates headers, and defaults to `QuarantineOnly`.
pub fn restore_local_backup_v2(
    dest_data_dir: &Path,
    backup_dir: &Path,
    expected_manifest: &ChainManifest,
    profile: StorageProfile,
    trust: RestoreTrustPolicy,
) -> Result<BackupManifestV2, StorageError> {
    std::fs::create_dir_all(dest_data_dir)?;
    let _lock = DirWriterLock::acquire(dest_data_dir)?;
    let dest_db = dest_data_dir.join("chain.db");
    if dest_db.exists() {
        return Err(StorageError::BackupInvalid(
            "destination chain.db already exists (no-clobber)".into(),
        ));
    }

    let mf_path = backup_dir.join("backup.manifest.json");
    let src_db = backup_dir.join("backup.db");
    let mf_bytes = std::fs::read(&mf_path)?;
    let mf: BackupManifestV2 = serde_json::from_slice(&mf_bytes)
        .map_err(|e| StorageError::BackupInvalid(e.to_string()))?;

    if mf.format_version != BACKUP_FORMAT_VERSION {
        return Err(StorageError::BackupInvalid(format!(
            "unsupported backup format_version {}",
            mf.format_version
        )));
    }
    if mf.schema_version != SCHEMA_VERSION {
        return Err(StorageError::SchemaMismatch {
            expected: SCHEMA_VERSION,
            found: mf.schema_version,
        });
    }
    if mf.network_name != expected_manifest.network_name
        || mf.chain_id_hex != expected_manifest.chain_id.to_hex()
        || mf.genesis_id_hex != expected_manifest.genesis_id.to_hex()
    {
        return Err(StorageError::NetworkMismatch);
    }

    let actual_bytes = std::fs::metadata(&src_db)?.len();
    if actual_bytes != mf.db_file_bytes {
        return Err(StorageError::BackupInvalid(
            "backup.db size mismatch vs manifest".into(),
        ));
    }
    let actual_sha = sha3_384_file(&src_db)?;
    if actual_sha.to_hex() != mf.db_sha3_384_hex {
        return Err(StorageError::BackupInvalid(
            "backup.db SHA3-384 digest mismatch vs manifest".into(),
        ));
    }
    if let RestoreTrustPolicy::ExplicitLocalTrust { pinned_db_sha3_384 } = trust {
        if actual_sha != pinned_db_sha3_384 {
            return Err(StorageError::BackupInvalid(
                "backup.db digest does not match explicitly pinned trusted digest".into(),
            ));
        }
    }

    // Copy to unique staging file in dest_data_dir and verify EVERYTHING structurally before rename
    let stage_dir = tempfile::Builder::new()
        .prefix("upow-restore-stage-")
        .tempdir_in(dest_data_dir)?;
    let staged_db = stage_dir.path().join("staged.db");
    std::fs::copy(&src_db, &staged_db)?;

    {
        let mut conn = Connection::open(&staged_db)?;
        configure_connection(&conn, profile)?;
        let integ: String = conn.query_row("PRAGMA integrity_check;", [], |r| r.get(0))?;
        if integ != "ok" {
            return Err(StorageError::BackupInvalid(format!(
                "integrity_check failed: {integ}"
            )));
        }
        let mut fk_stmt = conn.prepare("PRAGMA foreign_key_check;")?;
        let mut fk_rows = fk_stmt.query([])?;
        if fk_rows.next()?.is_some() {
            return Err(StorageError::BackupInvalid(
                "foreign_key_check failed".into(),
            ));
        }
        drop(fk_rows);
        drop(fk_stmt);

        let (role, _src_orig) = verify_meta_matches_manifest(&conn, expected_manifest)?;
        if role == DbRole::BenchmarkSynthetic {
            return Err(StorageError::BenchmarkDbRejected);
        }

        // Load tip & counters from SQLite `meta`
        let (tip_id_b, tip_h_i, tip_ts_i, tip_w_b, daa_e_i, daa_m_i, minted_b, burned_b): (
            Vec<u8>,
            i64,
            i64,
            Vec<u8>,
            i64,
            i64,
            Vec<u8>,
            Vec<u8>,
        ) = conn.query_row(
            "SELECT active_tip_id, active_height, active_timestamp, active_work,
                    active_daa_elapsed, active_daa_mtp, total_minted_u128, total_burned_u128
             FROM meta WHERE id = 1",
            [],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                    r.get(7)?,
                ))
            },
        )?;
        let tip = TipInfo {
            block_id: blob_to_hash384(&tip_id_b, "active_tip_id")?,
            height: i64_to_u64(tip_h_i, "active_height")?,
            timestamp: i64_to_u64(tip_ts_i, "active_timestamp")?,
            work: U512::from_be_bytes_64(&blob_to_64(&tip_w_b, "active_work")?),
            daa_clock: DaaClockState {
                elapsed_secs: i64_to_u64(daa_e_i, "active_daa_elapsed")?,
                mtp_secs: i64_to_u64(daa_m_i, "active_daa_mtp")?,
            },
        };
        let minted = blob_to_u128(&minted_b, "total_minted_u128")?;
        let burned = blob_to_u128(&burned_b, "total_burned_u128")?;

        // Check emission schedule & burned <= minted
        let exp_minted = cumulative_subsidy_through_u128(tip.height)?;
        if minted != exp_minted {
            return Err(StorageError::BackupInvalid(format!(
                "total_minted {minted} != expected schedule {exp_minted} at height {}",
                tip.height
            )));
        }
        if burned > minted {
            return Err(StorageError::BackupInvalid("burned > minted".into()));
        }

        // Verify EVERY canonical header along active_chain from genesis to tip (ZERO synthetic headers!)
        let mut active_cnt = 0u64;
        let mut prev_id = Hash384::ZERO;
        let mut cum_work = U512::ZERO;
        let mut recent_ts = Vec::with_capacity(MTP_WINDOW);
        {
            let mut stmt = conn.prepare(
                "SELECT ac.height, ac.block_id, h.parent_id, h.timestamp, h.raw_hdr, h.target, h.work, h.cum_work
                 FROM active_chain ac
                 JOIN headers h ON h.block_id = ac.block_id
                 ORDER BY ac.height ASC",
            )?;
            let mut rows = stmt.query([])?;
            while let Some(r) = rows.next()? {
                let h = i64_to_u64(r.get(0)?, "ac.height")?;
                let bid = blob_to_hash384(&r.get::<_, Vec<u8>>(1)?, "ac.block_id")?;
                let pid = blob_to_hash384(&r.get::<_, Vec<u8>>(2)?, "h.parent_id")?;
                let ts = i64_to_u64(r.get(3)?, "h.timestamp")?;
                let raw_hdr: Vec<u8> = r.get(4)?;
                let tgt_b: Vec<u8> = r.get(5)?;
                let work_b = blob_to_64(&r.get::<_, Vec<u8>>(6)?, "h.work")?;
                let cum_b = blob_to_64(&r.get::<_, Vec<u8>>(7)?, "h.cum_work")?;
                if h != active_cnt {
                    return Err(StorageError::BackupInvalid(
                        "non-contiguous active_chain height".into(),
                    ));
                }
                let hdr = BlockHeader::decode(&raw_hdr)?;
                let computed_bid = block_id(&raw_hdr);
                if computed_bid != bid
                    || hdr.chain_id != expected_manifest.chain_id
                    || hdr.height != h
                    || hdr.timestamp != ts
                    || hdr.parent_id != pid
                    || hdr.target.0.as_slice() != tgt_b.as_slice()
                {
                    return Err(StorageError::BackupInvalid(format!(
                        "corrupt canonical header at height {h}"
                    )));
                }
                if h == 0 {
                    if bid != expected_manifest.genesis_id || pid != Hash384::ZERO {
                        return Err(StorageError::BackupInvalid(
                            "genesis mismatch in backup active_chain".into(),
                        ));
                    }
                } else {
                    if pid != prev_id {
                        return Err(StorageError::BackupInvalid(format!(
                            "broken parent linkage at height {h}"
                        )));
                    }
                    let bw = Target256(hdr.target.0)
                        .block_work()
                        .ok_or_else(|| StorageError::BackupInvalid("zero target".into()))?;
                    if U512::from_be_bytes_64(&work_b) != bw {
                        return Err(StorageError::BackupInvalid(format!(
                            "per-block work mismatch at height {h}"
                        )));
                    }
                    cum_work = cum_work
                        .checked_add(bw)
                        .ok_or_else(|| StorageError::BackupInvalid("work overflow".into()))?;
                }
                if U512::from_be_bytes_64(&cum_b) != cum_work {
                    return Err(StorageError::BackupInvalid(format!(
                        "cum_work mismatch at height {h}"
                    )));
                }
                if recent_ts.len() >= MTP_WINDOW {
                    recent_ts.remove(0);
                }
                recent_ts.push(ts);
                prev_id = bid;
                active_cnt += 1;
            }
        }
        if active_cnt != tip.height + 1 || prev_id != tip.block_id || cum_work != tip.work {
            return Err(StorageError::BackupInvalid(
                "active_chain tip/count/work mismatch vs meta".into(),
            ));
        }

        // Verify live UTXO sum == minted - burned AND streaming state fingerprint matches manifest!
        let utxo_count = i64_to_u64(
            conn.query_row("SELECT COUNT(*) FROM utxo", [], |r| r.get::<_, i64>(0))?,
            "utxo_count",
        )?;
        let mut hasher = StateFingerprintHasher::new(
            expected_manifest,
            &tip,
            minted,
            burned,
            tip.daa_clock,
            &recent_ts,
            utxo_count,
        )?;
        let mut sum_utxo: u128 = 0;
        {
            let mut stmt = conn.prepare(
                "SELECT outpoint, amount, owner, created_height, is_coinbase
                 FROM utxo ORDER BY outpoint ASC",
            )?;
            let mut rows = stmt.query([])?;
            while let Some(r) = rows.next()? {
                let op = OutPoint::from_db_key(&blob_to_52(&r.get::<_, Vec<u8>>(0)?, "op")?);
                let rec = UtxoRecord {
                    amount: i64_to_u64(r.get(1)?, "amount")?,
                    owner: blob_to_hash384(&r.get::<_, Vec<u8>>(2)?, "owner")?,
                    created_height: i64_to_u64(r.get(3)?, "created_height")?,
                    is_coinbase: r.get::<_, i64>(4)? != 0,
                };
                if rec.created_height > tip.height {
                    return Err(StorageError::BackupInvalid(
                        "UTXO created_height > tip.height".into(),
                    ));
                }
                sum_utxo = sum_utxo
                    .checked_add(u128::from(rec.amount))
                    .ok_or_else(|| StorageError::BackupInvalid("UTXO sum overflow".into()))?;
                hasher.push_utxo(&op, &rec)?;
            }
        }
        if sum_utxo != (minted - burned) {
            return Err(StorageError::BackupInvalid(
                "UTXO sum != minted - burned".into(),
            ));
        }
        let fp = hasher.finalize()?;
        if fp.to_hex() != mf.state_fingerprint_hex {
            return Err(StorageError::BackupInvalid(
                "state fingerprint mismatch vs manifest".into(),
            ));
        }

        // Tag provenance explicitly based on trust decision!
        let (new_role, new_origin) = match trust {
            RestoreTrustPolicy::QuarantineOnly => {
                (DbRole::QuarantinedV1, ValidationOrigin::Quarantined)
            }
            RestoreTrustPolicy::ExplicitLocalTrust { .. } => (
                DbRole::RestoredLocalBackup,
                ValidationOrigin::LocallyTrustedBackup,
            ),
        };
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "UPDATE meta SET db_role = ?1, validation_origin = ?2 WHERE id = 1",
            params![new_role.as_str(), new_origin.as_str()],
        )?;
        tx.commit()?;
        conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE); PRAGMA journal_mode = DELETE;")?;
    }

    std::fs::rename(&staged_db, &dest_db)?;
    Ok(mf)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn o20_interrupted_backup_failpoint_and_clean_restore() {
        let src_dir = tempfile::tempdir().unwrap();
        let bk_fail = tempfile::tempdir().unwrap();
        let bk_ok = tempfile::tempdir().unwrap();
        let restore_dir = tempfile::tempdir().unwrap();

        let manifest = ChainManifest::active_network();
        let genesis = upow_consensus::pilot_genesis_block();
        let store = SqliteChainStore::open_with_manifest(
            &src_dir.path().join("chain.db"),
            manifest.clone(),
            genesis,
            StorageProfile::LowMem1GiB,
            true,
        )
        .unwrap();

        // Inject failpoint right after backup.db rename (before manifest & completion marker).
        FAIL_AFTER_DB_RENAME.with(|c| c.set(true));
        let err = store.create_local_backup_v2(bk_fail.path());
        FAIL_AFTER_DB_RENAME.with(|c| c.set(false));
        assert!(err.is_err(), "failpoint must abort backup publication");
        assert!(
            matches!(
                inspect_backup_dir(bk_fail.path()),
                BackupDirStatus::IncompletePreserved { .. }
            ),
            "interrupted backup must be flagged IncompletePreserved"
        );
        assert!(bk_fail.path().join("backup.db").exists(), "partial backup.db must be preserved for inspection");

        // Fresh backup succeeds cleanly with completion marker and verifies on restore.
        let mf = store.create_local_backup_v2(bk_ok.path()).unwrap();
        assert_eq!(inspect_backup_dir(bk_ok.path()), BackupDirStatus::Complete);
        let pinned = Hash384::from_hex(&mf.db_sha3_384_hex).unwrap();
        let restored = restore_local_backup_v2(
            restore_dir.path(),
            bk_ok.path(),
            &manifest,
            StorageProfile::LowMem1GiB,
            RestoreTrustPolicy::ExplicitLocalTrust {
                pinned_db_sha3_384: pinned,
            },
        )
        .unwrap();
        assert_eq!(restored.state_fingerprint_hex, mf.state_fingerprint_hex);
        assert_eq!(restored.tip_height, 0);
    }
}
