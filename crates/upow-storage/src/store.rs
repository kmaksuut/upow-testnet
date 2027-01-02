//! Core durable SQLite WAL chain store (`SqliteChainStore`).
//!
//! Guarantees:
//! - OS-level exclusive writer lock (`DirWriterLock`) on writer handles.
//! - Explicit `read_only`, `poisoned` (`CommittedReloadRequired`), `DbRole`, and `ValidationOrigin`.
//! - Fresh `meta` reads inside `BEGIN IMMEDIATE` (`owner_index_enabled`, `state_version`, `storage_revision`).
//! - Bounded `load_undo` queries & verified canonical `get_header`.
//! - Single consistent `BEGIN DEFERRED` read transaction for `compute_state_fingerprint` & `storage_stats`.
//! - Explicit `CheckpointStatus { busy, log, checkpointed }` and page/freelist disk metrics.

use std::path::{Path, PathBuf};

use rusqlite::{params, Connection, OptionalExtension, Transaction, TransactionBehavior};
use upow_consensus::{
    plan_block_transition, precheck_block_before_pow, validate_undo_preconditions, BlockUndo,
    ChainManifest, ChainReadView, ConsensusError, DaaClockState, StateFingerprintHasher, TipInfo,
    TxUndo, UtxoRecord, ValidatedBlockDelta,
};
use upow_pow::{verify_consensus_header_pow, ConsensusPowScratch, VerifiedHeaderToken};
use upow_primitives::{
    Block, BlockHeader, Hash384, OutPoint, Target256, TxBody, MAX_INPUTS_PER_BLOCK,
    MAX_OUTPUTS_PER_BLOCK, MAX_TX_PER_BLOCK, MTP_WINDOW, OUTPOINT_ENCODED_LEN, U512,
};

use crate::error::{i64_to_u64, u64_to_i64, StorageError};
use crate::failpoint::{Failpoint, FailpointHook};
use crate::lock::DirWriterLock;
use crate::schema::{
    configure_connection, configure_readonly_connection, init_schema, migrate_if_needed,
    verify_meta_matches_manifest, DbRole, ValidationOrigin, SCHEMA_VERSION,
};
use crate::StorageProfile;

pub type OwnerUtxoPage = (Vec<(OutPoint, UtxoRecord)>, u64, Hash384);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CheckpointStatus {
    pub busy: i64,
    pub log: i64,
    pub checkpointed: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StorageStats {
    pub active_height: u64,
    pub active_tip_id: Hash384,
    pub state_version: u64,
    pub storage_revision: u64,
    pub db_role: DbRole,
    pub validation_origin: ValidationOrigin,
    pub utxo_count: u64,
    pub header_count: u64,
    pub block_count: u64,
    pub pruned_block_count: u64,
    pub undo_count: u64,
    pub pruned_below_height: u64,
    pub total_minted: u128,
    pub total_burned: u128,
    pub db_file_bytes: u64,
    pub wal_file_bytes: u64,
    pub shm_file_bytes: u64,
    pub db_file_bytes_opt: Option<u64>,
    pub wal_file_bytes_opt: Option<u64>,
    pub shm_file_bytes_opt: Option<u64>,
    pub spool_bytes_opt: Option<u64>,
    pub sqlite_files_bytes: u64,
    pub total_storage_bytes: u64,
    pub page_size: u64,
    pub page_count: u64,
    pub freelist_count: u64,
    pub allocated_bytes: u64,
    pub reusable_bytes: u64,
    pub spool_bytes: u64,
    pub canonical_chain_bytes: u64,
    pub owner_index_enabled: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TxIndexEntry {
    pub txid: Hash384,
    pub block_id: Hash384,
    pub height: u64,
    pub tx_ord: u64,
    pub tx_kind: u8,
    pub fee: u64,
    pub burn: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OwnerHistoryEntry {
    pub owner: Hash384,
    pub height: u64,
    pub tx_ord: u64,
    pub txid: Hash384,
    /// `0` = received (incoming), `1` = sent (outgoing).
    pub direction: u8,
    pub amount_atomic: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlockMetaEntry {
    pub block_id: Hash384,
    pub height: u64,
    pub raw_bytes: u64,
    pub tx_count: u64,
    pub total_fees: u64,
    pub total_burn: u64,
    pub reward_atomic: u64,
    pub miner_owner: Option<Hash384>,
    pub observed_at_unix: Option<u64>,
    pub observed_live: bool,
    pub header_timestamp: u64,
    pub cum_work: U512,
}

pub struct SqliteChainStore {
    pub(crate) conn: Connection,
    pub(crate) _writer_lock: Option<DirWriterLock>,
    pub(crate) read_only: bool,
    pub(crate) poisoned: bool,
    pub(crate) db_path: PathBuf,
    pub(crate) manifest: ChainManifest,
    pub(crate) tip: TipInfo,
    pub(crate) total_minted: u128,
    pub(crate) total_burned: u128,
    pub(crate) state_version: u64,
    pub(crate) storage_revision: u64,
    pub(crate) pruned_below_height: u64,
    pub(crate) owner_index_enabled: bool,
    pub(crate) db_role: DbRole,
    pub(crate) validation_origin: ValidationOrigin,
    pub(crate) failpoint: FailpointHook,
}

impl SqliteChainStore {
    /// Opens (or initializes with genesis) the `UPOW-TESTNET-1` live SQLite WAL store.
    /// Rejects `BenchmarkSynthetic` DBs (`A-10`) and acquires exclusive OS writer lock (`A-06`).
    pub fn open_pilot(
        path: &Path,
        profile: StorageProfile,
        owner_index_enabled: bool,
    ) -> Result<Self, StorageError> {
        let store = Self::open_with_manifest_and_role(
            path,
            ChainManifest::active_network(),
            upow_consensus::pilot_genesis_block(),
            profile,
            owner_index_enabled,
            DbRole::PilotLive,
            ValidationOrigin::GenesisReplay,
            FailpointHook::none(),
        )?;
        if store.db_role == DbRole::BenchmarkSynthetic {
            return Err(StorageError::BenchmarkDbRejected);
        }
        Ok(store)
    }

    /// Opens a synthetic benchmark database explicitly tagged `DbRole::BenchmarkSynthetic` (`A-10`).
    /// Cannot be opened via `open_pilot()`.
    pub fn open_benchmark_synthetic(
        path: &Path,
        profile: StorageProfile,
    ) -> Result<Self, StorageError> {
        Self::open_with_manifest_and_role(
            path,
            ChainManifest::active_network(),
            upow_consensus::pilot_genesis_block(),
            profile,
            false,
            DbRole::BenchmarkSynthetic,
            ValidationOrigin::BenchmarkSynthetic,
            FailpointHook::none(),
        )
    }

    /// Opens an existing DB in read-only mode (no OS writer lock, mutations rejected).
    pub fn open_readonly(
        path: &Path,
        expected_manifest: ChainManifest,
        profile: StorageProfile,
    ) -> Result<Self, StorageError> {
        let conn = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        configure_readonly_connection(&conn, profile)?;
        let (db_role, validation_origin) = verify_meta_matches_manifest(&conn, &expected_manifest)?;
        let mut store = Self {
            conn,
            _writer_lock: None,
            read_only: true,
            poisoned: false,
            db_path: path.to_path_buf(),
            manifest: expected_manifest,
            tip: TipInfo {
                block_id: Hash384::ZERO,
                height: 0,
                timestamp: 0,
                work: U512::ZERO,
                daa_clock: DaaClockState::GENESIS,
            },
            total_minted: 0,
            total_burned: 0,
            state_version: 0,
            storage_revision: 0,
            pruned_below_height: 0,
            owner_index_enabled: false,
            db_role,
            validation_origin,
            failpoint: FailpointHook::none(),
        };
        store.reload_authoritative_state()?;
        Ok(store)
    }

    pub fn open_with_manifest(
        path: &Path,
        manifest: ChainManifest,
        genesis_block: Block,
        profile: StorageProfile,
        owner_index_enabled: bool,
    ) -> Result<Self, StorageError> {
        Self::open_with_manifest_and_role(
            path,
            manifest,
            genesis_block,
            profile,
            owner_index_enabled,
            DbRole::PilotLive,
            ValidationOrigin::GenesisReplay,
            FailpointHook::none(),
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn open_with_manifest_and_role(
        path: &Path,
        manifest: ChainManifest,
        genesis_block: Block,
        profile: StorageProfile,
        owner_index_enabled: bool,
        init_role: DbRole,
        init_origin: ValidationOrigin,
        migration_hook: FailpointHook,
    ) -> Result<Self, StorageError> {
        let data_dir = match path.parent() {
            Some(p) if !p.as_os_str().is_empty() => p,
            _ => Path::new("."),
        };
        let lock = DirWriterLock::acquire(data_dir)?;
        // Reject a different network before schema migration or journal settings.
        if path.is_file() && path.metadata()?.len() > 0 {
            let existing = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
            if existing.query_row("SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type='table' AND name='meta')", [], |r|r.get::<_,bool>(0))? {
                let foreign: bool = existing.query_row(
                    "SELECT EXISTS (SELECT 1 FROM meta WHERE id=1 AND (network_name<>?1 OR chain_id<>?2 OR genesis_id<>?3))",
                    rusqlite::params![manifest.network_name, &manifest.chain_id.0[..], &manifest.genesis_id.0[..]],
                    |row| row.get(0))?;
                if foreign { return Err(StorageError::NetworkMismatch); }
            }
        }
        let mut conn = Connection::open(path)?;
        configure_connection(&conn, profile)?;
        init_schema(&conn)?;

        let has_meta: Option<i64> = conn
            .query_row("SELECT id FROM meta WHERE id = 1", [], |r| r.get(0))
            .optional()?;
        if has_meta.is_none() {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let gen_hdr_bytes = genesis_block.header.encode();
            let gen_blk_bytes = genesis_block.encode()?;
            let zero_work = U512::ZERO.to_be_bytes_64();
            let gen_ts = u64_to_i64(manifest.genesis_timestamp, "genesis_timestamp")?;
            tx.execute(
                "INSERT INTO meta (
                    id, schema_version, network_name, chain_id, genesis_id, genesis_timestamp,
                    pow_limit, active_tip_id, active_height, active_timestamp, active_work,
                    active_daa_elapsed, active_daa_mtp, total_minted, total_burned,
                    total_minted_u128, total_burned_u128, state_version, storage_revision,
                    pruned_below_height, owner_index_enabled, db_role, validation_origin
                ) VALUES (1, ?1, ?2, ?3, ?4, ?5, ?6, ?7, 0, ?5, ?8, 0, 0, 0, 0, ?12, ?12, 0, 0, 0, ?9, ?10, ?11)",
                params![
                    SCHEMA_VERSION,
                    manifest.network_name,
                    manifest.chain_id.0.as_slice(),
                    manifest.genesis_id.0.as_slice(),
                    gen_ts,
                    manifest.pow_limit.0.as_slice(),
                    manifest.genesis_id.0.as_slice(),
                    zero_work.as_slice(),
                    i64::from(owner_index_enabled),
                    init_role.as_str(),
                    init_origin.as_str(),
                    0u128.to_be_bytes().as_slice(),
                ],
            )?;
            tx.execute(
                "INSERT INTO headers (block_id, parent_id, height, timestamp, raw_hdr, target, work, cum_work, daa_elapsed, daa_mtp, status)
                 VALUES (?1, ?2, 0, ?3, ?4, ?5, ?6, ?6, 0, 0, 2)",
                params![
                    manifest.genesis_id.0.as_slice(),
                    Hash384::ZERO.0.as_slice(),
                    gen_ts,
                    gen_hdr_bytes.as_slice(),
                    manifest.pow_limit.0.as_slice(),
                    zero_work.as_slice(),
                ],
            )?;
            tx.execute(
                "INSERT INTO active_chain (height, block_id) VALUES (0, ?1)",
                params![manifest.genesis_id.0.as_slice()],
            )?;
            tx.execute(
                "INSERT INTO blocks (block_id, height, pruned, raw_block) VALUES (?1, 0, 0, ?2)",
                params![manifest.genesis_id.0.as_slice(), gen_blk_bytes.as_slice()],
            )?;
            tx.execute(
                "INSERT INTO block_meta (block_id, height, raw_bytes, tx_count, total_fees, total_burn, reward_atomic, miner_owner, observed_at_unix, observed_live)
                 VALUES (?1, 0, ?2, 0, 0, 0, 0, NULL, NULL, 0)",
                params![
                    manifest.genesis_id.0.as_slice(),
                    gen_blk_bytes.len() as i64,
                ],
            )?;
            tx.commit()?;
        } else {
            migrate_if_needed(&mut conn, migration_hook)?;
        }

        let (db_role, validation_origin) = verify_meta_matches_manifest(&conn, &manifest)?;
        let mut store = Self {
            conn,
            _writer_lock: Some(lock),
            read_only: false,
            poisoned: false,
            db_path: path.to_path_buf(),
            manifest,
            tip: TipInfo {
                block_id: Hash384::ZERO,
                height: 0,
                timestamp: 0,
                work: U512::ZERO,
                daa_clock: DaaClockState::GENESIS,
            },
            total_minted: 0,
            total_burned: 0,
            state_version: 0,
            storage_revision: 0,
            pruned_below_height: 0,
            owner_index_enabled: false,
            db_role,
            validation_origin,
            failpoint: FailpointHook::none(),
        };
        store.reload_authoritative_state()?;
        Ok(store)
    }

    /// Opens an existing DB **without** mutating it, useful for quarantine inspection.
    pub(crate) fn ensure_usable(&self) -> Result<(), StorageError> {
        if self.poisoned {
            return Err(StorageError::StorePoisonedReloadRequired);
        }
        Ok(())
    }

    pub(crate) fn ensure_writable(&self) -> Result<(), StorageError> {
        self.ensure_usable()?;
        if self.read_only {
            return Err(StorageError::ReadOnlyHandle);
        }
        if self.db_role == DbRole::QuarantinedV1
            || self.validation_origin == ValidationOrigin::Quarantined
        {
            return Err(StorageError::QuarantinedDbReadOnly);
        }
        Ok(())
    }

    pub fn is_poisoned(&self) -> bool {
        self.poisoned
    }

    pub fn set_failpoint(&mut self, hook: FailpointHook) {
        self.failpoint = hook;
    }

    /// Reloads authoritative metadata directly from SQLite and clears `poisoned` flag (`A-05`).
    pub fn reload_authoritative_state(&mut self) -> Result<(), StorageError> {
        type MetaRow = (
            Vec<u8>,
            i64,
            i64,
            Vec<u8>,
            i64,
            i64,
            Vec<u8>,
            Vec<u8>,
            i64,
            i64,
            i64,
            i64,
            String,
            String,
        );
        let row: MetaRow = self.conn.query_row(
            "SELECT active_tip_id, active_height, active_timestamp, active_work,
                    active_daa_elapsed, active_daa_mtp, total_minted_u128, total_burned_u128,
                    state_version, storage_revision, pruned_below_height, owner_index_enabled,
                    db_role, validation_origin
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
                    r.get(8)?,
                    r.get(9)?,
                    r.get(10)?,
                    r.get(11)?,
                    r.get(12)?,
                    r.get(13)?,
                ))
            },
        )?;
        let block_id = blob_to_hash384(&row.0, "active_tip_id")?;
        let work_b = blob_to_64(&row.3, "active_work")?;
        self.tip = TipInfo {
            block_id,
            height: i64_to_u64(row.1, "active_height")?,
            timestamp: i64_to_u64(row.2, "active_timestamp")?,
            work: U512::from_be_bytes_64(&work_b),
            daa_clock: DaaClockState {
                elapsed_secs: i64_to_u64(row.4, "active_daa_elapsed")?,
                mtp_secs: i64_to_u64(row.5, "active_daa_mtp")?,
            },
        };
        self.total_minted = blob_to_u128(&row.6, "total_minted_u128")?;
        self.total_burned = blob_to_u128(&row.7, "total_burned_u128")?;
        self.state_version = i64_to_u64(row.8, "state_version")?;
        self.storage_revision = i64_to_u64(row.9, "storage_revision")?;
        self.pruned_below_height = i64_to_u64(row.10, "pruned_below_height")?;
        self.owner_index_enabled = row.11 != 0;
        self.db_role = DbRole::parse(&row.12)?;
        self.validation_origin = ValidationOrigin::parse(&row.13)?;
        self.poisoned = false;
        Ok(())
    }

    pub fn db_path(&self) -> &Path {
        &self.db_path
    }
    pub fn state_version(&self) -> u64 {
        self.state_version
    }
    pub fn storage_revision(&self) -> u64 {
        self.storage_revision
    }
    pub fn pruned_below_height(&self) -> u64 {
        self.pruned_below_height
    }
    pub fn db_role(&self) -> DbRole {
        self.db_role
    }
    pub fn validation_origin(&self) -> ValidationOrigin {
        self.validation_origin
    }
    pub fn owner_index_enabled(&self) -> bool {
        self.owner_index_enabled
    }
    pub fn circulating(&self) -> u128 {
        self.total_minted - self.total_burned
    }

    pub fn expected_next_target(&self) -> Target256 {
        self.manifest
            .expected_next_target(self.tip.height.saturating_add(1), &self.tip)
    }

    pub fn integrity_check(&self) -> Result<(), StorageError> {
        let res: String = self
            .conn
            .query_row("PRAGMA integrity_check", [], |r| r.get(0))?;
        if res != "ok" {
            return Err(StorageError::Corruption(format!("integrity_check: {res}")));
        }
        Ok(())
    }

    /// Runs `PRAGMA wal_checkpoint(TRUNCATE)` and returns the ACTUAL `(busy, log, checkpointed)`
    /// result instead of discarding busy status (`A-09`).
    pub fn checkpoint_wal(&self) -> Result<CheckpointStatus, StorageError> {
        self.ensure_usable()?;
        self.failpoint.check(Failpoint::DuringWalCheckpoint)?;
        let (busy, log, checkpointed): (i64, i64, i64) =
            self.conn
                .query_row("PRAGMA wal_checkpoint(TRUNCATE);", [], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?))
                })?;
        Ok(CheckpointStatus {
            busy,
            log,
            checkpointed,
        })
    }

    pub fn load_recent_timestamps(&self) -> Result<Vec<u64>, StorageError> {
        self.ensure_usable()?;
        let mut stmt = self.conn.prepare_cached(
            "SELECT h.timestamp
             FROM active_chain ac
             JOIN headers h ON h.block_id = ac.block_id
             WHERE ac.height <= ?1
             ORDER BY ac.height DESC
             LIMIT ?2",
        )?;
        let tip_h = u64_to_i64(self.tip.height, "tip.height")?;
        let rows = stmt.query_map(params![tip_h, MTP_WINDOW as i64], |r| r.get::<_, i64>(0))?;
        let mut ts = Vec::with_capacity(MTP_WINDOW);
        for row in rows {
            ts.push(i64_to_u64(row?, "header.timestamp")?);
        }
        ts.reverse();
        Ok(ts)
    }

    pub fn get_utxo_point(&self, op: &OutPoint) -> Result<Option<UtxoRecord>, StorageError> {
        self.ensure_usable()?;
        let key = op.to_db_key();
        let mut stmt = self.conn.prepare_cached(
            "SELECT amount, owner, created_height, is_coinbase FROM utxo WHERE outpoint = ?1",
        )?;
        let row = stmt
            .query_row(params![key.as_slice()], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, Vec<u8>>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, i64>(3)?,
                ))
            })
            .optional()?;
        match row {
            None => Ok(None),
            Some((amt, own, ch, cb)) => Ok(Some(UtxoRecord {
                amount: i64_to_u64(amt, "utxo.amount")?,
                owner: blob_to_hash384(&own, "utxo.owner")?,
                created_height: i64_to_u64(ch, "utxo.created_height")?,
                is_coinbase: cb != 0,
            })),
        }
    }

    pub fn get_block_bytes(&self, block_id: &Hash384) -> Result<Option<Vec<u8>>, StorageError> {
        self.ensure_usable()?;
        let mut stmt = self
            .conn
            .prepare_cached("SELECT pruned, raw_block FROM blocks WHERE block_id = ?1")?;
        let row: Option<(i64, Option<Vec<u8>>)> = stmt
            .query_row(params![block_id.0.as_slice()], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .optional()?;
        match row {
            None => Ok(None),
            Some((1, _)) => Ok(None),
            Some((_, bytes)) => Ok(bytes),
        }
    }

    pub fn has_block_body(&self, block_id: &Hash384) -> Result<bool, StorageError> {
        Ok(self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM blocks WHERE block_id=?1 AND raw_block IS NOT NULL AND pruned=0)",
            params![&block_id.0[..]],
            |row| row.get(0),
        )?)
    }

    pub fn is_block_pruned(&self, block_id: &Hash384) -> Result<bool, StorageError> {
        self.ensure_usable()?;
        let row: Option<i64> = self
            .conn
            .query_row(
                "SELECT pruned FROM blocks WHERE block_id = ?1",
                params![block_id.0.as_slice()],
                |r| r.get(0),
            )
            .optional()?;
        Ok(row == Some(1))
    }

    pub fn get_active_block_id_at(&self, height: u64) -> Result<Option<Hash384>, StorageError> {
        self.ensure_usable()?;
        let h = u64_to_i64(height, "height")?;
        let row: Option<Vec<u8>> = self
            .conn
            .query_row(
                "SELECT block_id FROM active_chain WHERE height = ?1",
                params![h],
                |r| r.get(0),
            )
            .optional()?;
        match row {
            None => Ok(None),
            Some(b) => Ok(Some(blob_to_hash384(&b, "active_chain.block_id")?)),
        }
    }

    /// Returns spent input `(owner, amount)` records grouped by transaction ordinal from `undo_ops`.
    pub fn get_block_spent_by_tx_ord(
        &self,
        block_id: &Hash384,
    ) -> Result<std::collections::HashMap<usize, Vec<(Hash384, u64)>>, StorageError> {
        self.ensure_usable()?;
        let mut stmt = self.conn.prepare_cached(
            "SELECT tx_ord, owner, amount
             FROM undo_ops
             WHERE block_id = ?1 AND op_kind = 0
             ORDER BY tx_ord ASC, op_ord ASC",
        )?;
        let rows = stmt.query_map(params![block_id.0.as_slice()], |r| {
            let tx_ord: i64 = r.get(0)?;
            let owner: Option<Vec<u8>> = r.get(1)?;
            let amount: Option<i64> = r.get(2)?;
            Ok((tx_ord, owner, amount))
        })?;
        let mut map: std::collections::HashMap<usize, Vec<(Hash384, u64)>> =
            std::collections::HashMap::new();
        for row in rows {
            let (tx_ord, owner_opt, amount_opt) = row?;
            let idx = i64_to_u64(tx_ord, "undo_ops.tx_ord")? as usize;
            let owner_b =
                owner_opt.ok_or_else(|| StorageError::Corruption("null undo owner".into()))?;
            let owner = blob_to_hash384(&owner_b, "undo_ops.owner")?;
            let amt = i64_to_u64(
                amount_opt.ok_or_else(|| StorageError::Corruption("null undo amount".into()))?,
                "undo_ops.amount",
            )?;
            map.entry(idx).or_default().push((owner, amt));
        }
        Ok(map)
    }

    /// Streams all live UTXOs inside a SINGLE consistent `BEGIN DEFERRED` read transaction (`A-06`).
    pub fn compute_state_fingerprint(&self) -> Result<Hash384, StorageError> {
        self.ensure_usable()?;
        let tx = self.conn.unchecked_transaction()?;
        let (tip_id_b, tip_h_i, tip_ts_i, tip_w_b, daa_e_i, daa_m_i, minted_b, burned_b): (
            Vec<u8>,
            i64,
            i64,
            Vec<u8>,
            i64,
            i64,
            Vec<u8>,
            Vec<u8>,
        ) = tx.query_row(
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

        let mut recent = Vec::with_capacity(MTP_WINDOW);
        {
            let mut stmt = tx.prepare(
                "SELECT h.timestamp
                 FROM active_chain ac
                 JOIN headers h ON h.block_id = ac.block_id
                 WHERE ac.height <= ?1
                 ORDER BY ac.height DESC
                 LIMIT ?2",
            )?;
            let rows =
                stmt.query_map(params![tip_h_i, MTP_WINDOW as i64], |r| r.get::<_, i64>(0))?;
            for row in rows {
                recent.push(i64_to_u64(row?, "header.timestamp")?);
            }
        }
        recent.reverse();

        let count = i64_to_u64(
            tx.query_row("SELECT COUNT(*) FROM utxo", [], |r| r.get::<_, i64>(0))?,
            "utxo_count",
        )?;
        let mut hasher = StateFingerprintHasher::new(
            &self.manifest,
            &tip,
            minted,
            burned,
            tip.daa_clock,
            &recent,
            count,
        )?;
        {
            let mut stmt = tx.prepare(
                "SELECT outpoint, amount, owner, created_height, is_coinbase
                 FROM utxo ORDER BY outpoint ASC",
            )?;
            let mut rows = stmt.query([])?;
            while let Some(r) = rows.next()? {
                let op_b: Vec<u8> = r.get(0)?;
                let op = OutPoint::from_db_key(&blob_to_52(&op_b, "utxo.outpoint")?);
                let rec = UtxoRecord {
                    amount: i64_to_u64(r.get(1)?, "utxo.amount")?,
                    owner: blob_to_hash384(&r.get::<_, Vec<u8>>(2)?, "utxo.owner")?,
                    created_height: i64_to_u64(r.get(3)?, "utxo.created_height")?,
                    is_coinbase: r.get::<_, i64>(4)? != 0,
                };
                hasher.push_utxo(&op, &rec)?;
            }
        }
        tx.commit()?;
        Ok(hasher.finalize()?)
    }

    pub fn apply_block(
        &mut self,
        block: &Block,
        scratch: &mut ConsensusPowScratch,
    ) -> Result<BlockUndo, StorageError> {
        self.apply_block_observed(block, scratch, None, false)
    }

    pub fn apply_block_observed(
        &mut self,
        block: &Block,
        scratch: &mut ConsensusPowScratch,
        observed_at_unix: Option<u64>,
        observed_live: bool,
    ) -> Result<BlockUndo, StorageError> {
        self.ensure_writable()?;
        let (_raw, exp_target, _tids, _wids) = precheck_block_before_pow(self, block)?;
        let token = verify_consensus_header_pow(
            &block.header,
            &exp_target,
            &self.manifest.pow_limit,
            &self.manifest.chain_id,
            scratch,
        )?;
        self.apply_verified_block_observed(block, &token, observed_at_unix, observed_live)
    }

    /// Reuses an opaque `VerifiedHeaderToken` issued by the local PoW verifier (O01).
    /// `plan_block_transition` still checks exact header, chain ID, block ID, expected target,
    /// and complete body/transaction/witness/UTXO transition validity.
    pub fn apply_verified_block(
        &mut self,
        block: &Block,
        token: &VerifiedHeaderToken,
    ) -> Result<BlockUndo, StorageError> {
        self.apply_verified_block_observed(block, token, None, false)
    }

    pub fn apply_verified_block_observed(
        &mut self,
        block: &Block,
        token: &VerifiedHeaderToken,
        observed_at_unix: Option<u64>,
        observed_live: bool,
    ) -> Result<BlockUndo, StorageError> {
        self.ensure_writable()?;
        let delta = plan_block_transition(self, block, token)?;
        let observed_version = self.state_version;
        self.commit_delta_observed(delta, block, observed_version, observed_at_unix, observed_live)
    }

    pub(crate) fn commit_delta_observed(
        &mut self,
        delta: ValidatedBlockDelta,
        block: &Block,
        observed_version: u64,
        observed_at_unix: Option<u64>,
        observed_live: bool,
    ) -> Result<BlockUndo, StorageError> {
        self.ensure_writable()?;
        let hook = self.failpoint;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        hook.check(Failpoint::AfterBegin)?;

        let owner_idx = apply_delta_in_tx(
            &tx,
            &delta,
            Some(block),
            observed_at_unix,
            observed_live,
            observed_version,
            hook,
        )?;

        hook.check(Failpoint::BeforeCommit)?;
        tx.commit()?;

        // Commit succeeded durably! Any post-commit error poisons this handle (A-05).
        if let Err(e) = hook.check(Failpoint::AfterCommitBeforePublish) {
            self.poisoned = true;
            return Err(StorageError::CommittedReloadRequired(e.to_string()));
        }

        self.tip = delta.new_tip;
        self.total_minted = delta.new_minted;
        self.total_burned = delta.new_burned;
        self.owner_index_enabled = owner_idx;
        self.state_version = observed_version
            .checked_add(1)
            .ok_or(StorageError::IntegerRange("state_version"))?;
        Ok(delta.undo)
    }

    pub fn undo_tip(&mut self) -> Result<Hash384, StorageError> {
        self.ensure_writable()?;
        if self.tip.height == 0 {
            return Err(ConsensusError::CannotUndoGenesis.into());
        }
        if self.tip.height <= self.pruned_below_height {
            return Err(StorageError::UndoPruned {
                required_height: self.tip.height,
                pruned_below: self.pruned_below_height,
            });
        }
        let undo = self.load_undo(&self.tip.block_id)?;
        validate_undo_preconditions(self, &undo)?;

        let observed_version = self.state_version;
        let hook = self.failpoint;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        hook.check(Failpoint::AfterBegin)?;

        let owner_idx = apply_undo_in_tx(&tx, &undo, observed_version, hook)?;

        hook.check(Failpoint::BeforeCommit)?;
        tx.commit()?;

        if let Err(e) = hook.check(Failpoint::AfterCommitBeforePublish) {
            self.poisoned = true;
            return Err(StorageError::CommittedReloadRequired(e.to_string()));
        }

        let undone_id = undo.applied_block_id();
        self.tip = undo.prev_tip().clone();
        self.total_minted = undo.prev_minted();
        self.total_burned = undo.prev_burned();
        self.owner_index_enabled = owner_idx;
        self.state_version = observed_version
            .checked_add(1)
            .ok_or(StorageError::IntegerRange("state_version"))?;
        Ok(undone_id)
    }

    pub(crate) fn load_undo(&self, block_id: &Hash384) -> Result<BlockUndo, StorageError> {
        load_undo_bounded(&self.conn, block_id)
    }

    pub fn owner_balance(&self, owner: &Hash384) -> Result<(u64, u64), StorageError> {
        self.ensure_usable()?;
        if !self.owner_index_enabled {
            return Err(StorageError::IndexDisabled);
        }
        let mut stmt = self.conn.prepare_cached(
            "SELECT u.amount FROM owner_utxos o
             JOIN utxo u ON u.outpoint = o.outpoint
             WHERE o.owner = ?1",
        )?;
        let rows = stmt.query_map(params![owner.0.as_slice()], |r| r.get::<_, i64>(0))?;
        let mut sum: u64 = 0;
        let mut count: u64 = 0;
        for r in rows {
            let amt = i64_to_u64(r?, "utxo.amount")?;
            sum = sum
                .checked_add(amt)
                .ok_or(StorageError::IntegerRange("owner_balance"))?;
            count += 1;
        }
        Ok((sum, count))
    }

    /// Paginated keyset owner UTXO query (E02 — zero unbounded OFFSET scans).
    pub fn list_owner_utxos(
        &self,
        owner: &Hash384,
        after_outpoint: Option<&[u8; OUTPOINT_ENCODED_LEN]>,
        limit: usize,
    ) -> Result<OwnerUtxoPage, StorageError> {
        self.ensure_usable()?;
        if !self.owner_index_enabled {
            return Err(StorageError::IndexDisabled);
        }
        // Allow up to 257 so callers requesting a 256-row page can fetch `limit + 1`
        // for cursor lookahead (`has_more = rows.len() > 256`).
        let cap = limit.clamp(1, 257) as i64;
        let mut out = Vec::new();
        let tx = self.conn.unchecked_transaction()?;
        let (tip_id_b, ver_i): (Vec<u8>, i64) = tx.query_row(
            "SELECT active_tip_id, state_version FROM meta WHERE id = 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let tip_id = blob_to_hash384(&tip_id_b, "active_tip_id")?;
        let ver = i64_to_u64(ver_i, "state_version")?;
        if let Some(cursor) = after_outpoint {
            let mut stmt = tx.prepare(
                "SELECT o.outpoint, u.amount, u.owner, u.created_height, u.is_coinbase
                 FROM owner_utxos o
                 JOIN utxo u ON u.outpoint = o.outpoint
                 WHERE o.owner = ?1 AND o.outpoint > ?2
                 ORDER BY o.outpoint ASC
                 LIMIT ?3",
            )?;
            let rows =
                stmt.query_map(params![owner.0.as_slice(), cursor.as_slice(), cap], |r| {
                    Ok((
                        r.get::<_, Vec<u8>>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, Vec<u8>>(2)?,
                        r.get::<_, i64>(3)?,
                        r.get::<_, i64>(4)?,
                    ))
                })?;
            for row in rows {
                let (op_b, amt, own_b, ch, cb) = row?;
                out.push((
                    OutPoint::from_db_key(&blob_to_52(&op_b, "op")?),
                    UtxoRecord {
                        amount: i64_to_u64(amt, "amount")?,
                        owner: blob_to_hash384(&own_b, "owner")?,
                        created_height: i64_to_u64(ch, "created_height")?,
                        is_coinbase: cb != 0,
                    },
                ));
            }
        } else {
            let mut stmt = tx.prepare(
                "SELECT o.outpoint, u.amount, u.owner, u.created_height, u.is_coinbase
                 FROM owner_utxos o
                 JOIN utxo u ON u.outpoint = o.outpoint
                 WHERE o.owner = ?1
                 ORDER BY o.outpoint ASC
                 LIMIT ?2",
            )?;
            let rows = stmt.query_map(params![owner.0.as_slice(), cap], |r| {
                Ok((
                    r.get::<_, Vec<u8>>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, Vec<u8>>(2)?,
                    r.get::<_, i64>(3)?,
                    r.get::<_, i64>(4)?,
                ))
            })?;
            for row in rows {
                let (op_b, amt, own_b, ch, cb) = row?;
                out.push((
                    OutPoint::from_db_key(&blob_to_52(&op_b, "op")?),
                    UtxoRecord {
                        amount: i64_to_u64(amt, "amount")?,
                        owner: blob_to_hash384(&own_b, "owner")?,
                        created_height: i64_to_u64(ch, "created_height")?,
                        is_coinbase: cb != 0,
                    },
                ));
            }
        }
        Ok((out, ver, tip_id))
    }

    /// Rebuilds `owner_utxos` inside `BEGIN IMMEDIATE` and increments `storage_revision` (`A-06`).
    pub fn rebuild_owner_index(&mut self) -> Result<u64, StorageError> {
        self.ensure_writable()?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let db_rev = i64_to_u64(
            tx.query_row("SELECT storage_revision FROM meta WHERE id = 1", [], |r| {
                r.get::<_, i64>(0)
            })?,
            "storage_revision",
        )?;
        let next_rev = db_rev
            .checked_add(1)
            .ok_or(StorageError::IntegerRange("storage_revision"))?;
        tx.execute("DELETE FROM owner_utxos", [])?;
        let inserted = tx.execute(
            "INSERT INTO owner_utxos (owner, outpoint) SELECT owner, outpoint FROM utxo",
            [],
        )? as u64;
        tx.execute(
            "UPDATE meta SET owner_index_enabled = 1, storage_revision = ?1 WHERE id = 1",
            params![u64_to_i64(next_rev, "storage_revision")?],
        )?;
        tx.commit()?;
        self.owner_index_enabled = true;
        self.storage_revision = next_rev;
        Ok(inserted)
    }

    pub fn storage_stats(&self) -> Result<StorageStats, StorageError> {
        self.ensure_usable()?;
        let tx = self.conn.unchecked_transaction()?;
        let q = |sql: &str| -> Result<u64, StorageError> {
            let v: i64 = tx.query_row(sql, [], |r| r.get(0))?;
            i64_to_u64(v, "count")
        };
        let page_size = i64_to_u64(
            tx.query_row("PRAGMA page_size;", [], |r| r.get::<_, i64>(0))?,
            "page_size",
        )?;
        let page_count = i64_to_u64(
            tx.query_row("PRAGMA page_count;", [], |r| r.get::<_, i64>(0))?,
            "page_count",
        )?;
        let freelist_count = i64_to_u64(
            tx.query_row("PRAGMA freelist_count;", [], |r| r.get::<_, i64>(0))?,
            "freelist_count",
        )?;
        let file_len_opt = |p: &Path| -> Option<u64> {
            match std::fs::metadata(p) {
                Ok(m) => Some(m.len()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(0),
                Err(_) => None,
            }
        };
        let base = self.db_path.to_string_lossy();
        let wal_path = PathBuf::from(format!("{base}-wal"));
        let shm_path = PathBuf::from(format!("{base}-shm"));
        let spool_dir = self
            .db_path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join("spool");
        let spool_bytes_opt: Option<u64> = match std::fs::read_dir(&spool_dir) {
            Ok(rd) => {
                let mut sum: u64 = 0;
                let mut unreadable = false;
                for ent in rd {
                    match ent.and_then(|e| e.metadata()) {
                        Ok(m) => sum = sum.saturating_add(m.len()),
                        Err(_) => {
                            unreadable = true;
                            break;
                        }
                    }
                }
                if unreadable { None } else { Some(sum) }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(0),
            Err(_) => None,
        };
        let db_file_bytes_opt = file_len_opt(&self.db_path);
        let wal_file_bytes_opt = file_len_opt(&wal_path);
        let shm_file_bytes_opt = file_len_opt(&shm_path);
        let db_file_bytes = db_file_bytes_opt.unwrap_or(0);
        let wal_file_bytes = wal_file_bytes_opt.unwrap_or(0);
        let shm_file_bytes = shm_file_bytes_opt.unwrap_or(0);
        let spool_bytes = spool_bytes_opt.unwrap_or(0);
        let sqlite_files_bytes = compute_sqlite_files_bytes(db_file_bytes, wal_file_bytes, shm_file_bytes);
        let total_storage_bytes = compute_total_storage_bytes(sqlite_files_bytes, spool_bytes);

        let canonical_chain_bytes = q("SELECT COALESCE(SUM(raw_bytes), 0) FROM block_meta")?;

        Ok(StorageStats {
            active_height: self.tip.height,
            active_tip_id: self.tip.block_id,
            state_version: self.state_version,
            storage_revision: self.storage_revision,
            db_role: self.db_role,
            validation_origin: self.validation_origin,
            utxo_count: q("SELECT COUNT(*) FROM utxo")?,
            header_count: q("SELECT COUNT(*) FROM headers")?,
            block_count: q("SELECT COUNT(*) FROM blocks")?,
            pruned_block_count: q("SELECT COUNT(*) FROM blocks WHERE pruned = 1")?,
            undo_count: q("SELECT COUNT(*) FROM undo_blocks")?,
            pruned_below_height: self.pruned_below_height,
            total_minted: self.total_minted,
            total_burned: self.total_burned,
            db_file_bytes,
            wal_file_bytes,
            shm_file_bytes,
            db_file_bytes_opt,
            wal_file_bytes_opt,
            shm_file_bytes_opt,
            spool_bytes_opt,
            sqlite_files_bytes,
            total_storage_bytes,
            page_size,
            page_count,
            freelist_count,
            allocated_bytes: page_count.saturating_mul(page_size),
            reusable_bytes: freelist_count.saturating_mul(page_size),
            spool_bytes,
            canonical_chain_bytes,
            owner_index_enabled: self.owner_index_enabled,
        })
    }

    pub fn get_header(&self, block_id: &Hash384) -> Result<Option<BlockHeader>, StorageError> {
        Ok(self.get_header_info(block_id)?.map(|i| i.header))
    }

    /// O(1) disk-backed TxID lookup removing the old last-512-block scan ambiguity (O04/O05).
    pub fn lookup_tx_index(&self, txid: &Hash384) -> Result<Option<TxIndexEntry>, StorageError> {
        self.ensure_usable()?;
        let row: Option<(Vec<u8>, i64, i64, i64, i64, i64)> = self
            .conn
            .query_row(
                "SELECT block_id, height, tx_ord, tx_kind, fee, burn FROM tx_index WHERE txid = ?1",
                params![txid.0.as_slice()],
                |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                    ))
                },
            )
            .optional()?;
        match row {
            None => Ok(None),
            Some((bid_b, h_i, ord_i, kind_i, fee_i, burn_i)) => Ok(Some(TxIndexEntry {
                txid: *txid,
                block_id: blob_to_hash384(&bid_b, "tx_index.block_id")?,
                height: i64_to_u64(h_i, "tx_index.height")?,
                tx_ord: i64_to_u64(ord_i, "tx_index.tx_ord")?,
                tx_kind: u8::try_from(kind_i).unwrap_or(0),
                fee: i64_to_u64(fee_i, "tx_index.fee")?,
                burn: i64_to_u64(burn_i, "tx_index.burn")?,
            })),
        }
    }

    /// Pinned paginated owner history query covering ALL v1 and v2 inputs/outputs (O04/O05).
    /// `direction`: `None` = all, `Some(0)` = incoming/received, `Some(1)` = outgoing/sent.
    pub fn list_owner_history_page(
        &self,
        owner: &Hash384,
        direction: Option<u8>,
        offset: usize,
        limit: usize,
    ) -> Result<(Vec<OwnerHistoryEntry>, u64, Hash384, u64, u64), StorageError> {
        self.ensure_usable()?;
        let cap = limit.clamp(1, 200) as i64;
        let off = offset as i64;
        let tx = self.conn.unchecked_transaction()?;
        let (tip_id_b, tip_h_i, ver_i): (Vec<u8>, i64, i64) = tx.query_row(
            "SELECT active_tip_id, active_height, state_version FROM meta WHERE id = 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        let total: i64 = if let Some(dir) = direction {
            tx.query_row(
                "SELECT COUNT(*) FROM owner_history WHERE owner = ?1 AND direction = ?2",
                params![owner.0.as_slice(), i64::from(dir)],
                |r| r.get(0),
            )?
        } else {
            tx.query_row(
                "SELECT COUNT(*) FROM owner_history WHERE owner = ?1",
                params![owner.0.as_slice()],
                |r| r.get(0),
            )?
        };
        let mut out = Vec::new();
        if let Some(dir) = direction {
            let mut stmt = tx.prepare(
                "SELECT height, tx_ord, txid, direction, amount_atomic
                 FROM owner_history
                 WHERE owner = ?1 AND direction = ?2
                 ORDER BY height DESC, tx_ord DESC, direction ASC
                 LIMIT ?3 OFFSET ?4",
            )?;
            let rows = stmt.query_map(
                params![owner.0.as_slice(), i64::from(dir), cap, off],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, Vec<u8>>(2)?,
                        r.get::<_, i64>(3)?,
                        r.get::<_, i64>(4)?,
                    ))
                },
            )?;
            for row in rows {
                let (h_i, ord_i, tid_b, d_i, amt_i) = row?;
                out.push(OwnerHistoryEntry {
                    owner: *owner,
                    height: i64_to_u64(h_i, "oh.height")?,
                    tx_ord: i64_to_u64(ord_i, "oh.tx_ord")?,
                    txid: blob_to_hash384(&tid_b, "oh.txid")?,
                    direction: u8::try_from(d_i).unwrap_or(0),
                    amount_atomic: i64_to_u64(amt_i, "oh.amount")?,
                });
            }
        } else {
            let mut stmt = tx.prepare(
                "SELECT height, tx_ord, txid, direction, amount_atomic
                 FROM owner_history
                 WHERE owner = ?1
                 ORDER BY height DESC, tx_ord DESC, direction ASC
                 LIMIT ?2 OFFSET ?3",
            )?;
            let rows = stmt.query_map(params![owner.0.as_slice(), cap, off], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, Vec<u8>>(2)?,
                    r.get::<_, i64>(3)?,
                    r.get::<_, i64>(4)?,
                ))
            })?;
            for row in rows {
                let (h_i, ord_i, tid_b, d_i, amt_i) = row?;
                out.push(OwnerHistoryEntry {
                    owner: *owner,
                    height: i64_to_u64(h_i, "oh.height")?,
                    tx_ord: i64_to_u64(ord_i, "oh.tx_ord")?,
                    txid: blob_to_hash384(&tid_b, "oh.txid")?,
                    direction: u8::try_from(d_i).unwrap_or(0),
                    amount_atomic: i64_to_u64(amt_i, "oh.amount")?,
                });
            }
        }
        Ok((
            out,
            i64_to_u64(total, "oh.total")?,
            blob_to_hash384(&tip_id_b, "active_tip_id")?,
            i64_to_u64(tip_h_i, "active_height")?,
            i64_to_u64(ver_i, "state_version")?,
        ))
    }

    /// Reads indexed block summaries descending from `before_height` (O(1), no body decode).
    pub fn list_block_meta_recent(
        &self,
        before_height: Option<u64>,
        limit: usize,
    ) -> Result<Vec<BlockMetaEntry>, StorageError> {
        self.ensure_usable()?;
        let cap = limit.clamp(1, 200) as i64;
        let max_h = u64_to_i64(before_height.unwrap_or(self.tip.height), "before_height")?;
        let mut stmt = self.conn.prepare_cached(
            "SELECT bm.block_id, bm.height, bm.raw_bytes, bm.tx_count, bm.total_fees,
                    bm.total_burn, bm.reward_atomic, bm.miner_owner, bm.observed_at_unix,
                    bm.observed_live, h.timestamp, h.cum_work
             FROM active_chain ac
             JOIN block_meta bm ON bm.block_id = ac.block_id
             JOIN headers h ON h.block_id = ac.block_id
             WHERE ac.height <= ?1
             ORDER BY ac.height DESC
             LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![max_h, cap], |r| {
            Ok((
                r.get::<_, Vec<u8>>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, i64>(4)?,
                r.get::<_, i64>(5)?,
                r.get::<_, i64>(6)?,
                r.get::<_, Option<Vec<u8>>>(7)?,
                r.get::<_, Option<i64>>(8)?,
                r.get::<_, i64>(9)?,
                r.get::<_, i64>(10)?,
                r.get::<_, Vec<u8>>(11)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (bid_b, h_i, raw_i, txc_i, fee_i, burn_i, rew_i, mo_opt, obs_opt, live_i, ts_i, cw_b) =
                row?;
            let miner_owner = match mo_opt {
                Some(b) if b.len() == 48 => Some(blob_to_hash384(&b, "bm.miner_owner")?),
                _ => None,
            };
            let observed_at_unix = match obs_opt {
                Some(v) => Some(i64_to_u64(v, "bm.observed_at_unix")?),
                None => None,
            };
            out.push(BlockMetaEntry {
                block_id: blob_to_hash384(&bid_b, "bm.block_id")?,
                height: i64_to_u64(h_i, "bm.height")?,
                raw_bytes: i64_to_u64(raw_i, "bm.raw_bytes")?,
                tx_count: i64_to_u64(txc_i, "bm.tx_count")?,
                total_fees: i64_to_u64(fee_i, "bm.total_fees")?,
                total_burn: i64_to_u64(burn_i, "bm.total_burn")?,
                reward_atomic: i64_to_u64(rew_i, "bm.reward_atomic")?,
                miner_owner,
                observed_at_unix,
                observed_live: live_i != 0,
                header_timestamp: i64_to_u64(ts_i, "h.timestamp")?,
                cum_work: U512::from_be_bytes_64(&blob_to_64(&cw_b, "h.cum_work")?),
            });
        }
        Ok(out)
    }

    pub fn get_block_meta(&self, block_id: &Hash384) -> Result<Option<BlockMetaEntry>, StorageError> {
        self.ensure_usable()?;
        let row: Option<(
            i64,
            i64,
            i64,
            i64,
            i64,
            i64,
            Option<Vec<u8>>,
            Option<i64>,
            i64,
            i64,
            Vec<u8>,
        )> = self
            .conn
            .query_row(
                "SELECT bm.height, bm.raw_bytes, bm.tx_count, bm.total_fees,
                        bm.total_burn, bm.reward_atomic, bm.miner_owner, bm.observed_at_unix,
                        bm.observed_live, h.timestamp, h.cum_work
                 FROM block_meta bm
                 JOIN headers h ON h.block_id = bm.block_id
                 WHERE bm.block_id = ?1",
                params![block_id.0.as_slice()],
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
                        r.get(8)?,
                        r.get(9)?,
                        r.get(10)?,
                    ))
                },
            )
            .optional()?;
        match row {
            None => Ok(None),
            Some((h_i, raw_i, txc_i, fee_i, burn_i, rew_i, mo_opt, obs_opt, live_i, ts_i, cw_b)) => {
                let miner_owner = match mo_opt {
                    Some(b) if b.len() == 48 => Some(blob_to_hash384(&b, "bm.miner_owner")?),
                    _ => None,
                };
                let observed_at_unix = match obs_opt {
                    Some(v) => Some(i64_to_u64(v, "bm.observed_at_unix")?),
                    None => None,
                };
                Ok(Some(BlockMetaEntry {
                    block_id: *block_id,
                    height: i64_to_u64(h_i, "bm.height")?,
                    raw_bytes: i64_to_u64(raw_i, "bm.raw_bytes")?,
                    tx_count: i64_to_u64(txc_i, "bm.tx_count")?,
                    total_fees: i64_to_u64(fee_i, "bm.total_fees")?,
                    total_burn: i64_to_u64(burn_i, "bm.total_burn")?,
                    reward_atomic: i64_to_u64(rew_i, "bm.reward_atomic")?,
                    miner_owner,
                    observed_at_unix,
                    observed_live: live_i != 0,
                    header_timestamp: i64_to_u64(ts_i, "h.timestamp")?,
                    cum_work: U512::from_be_bytes_64(&blob_to_64(&cw_b, "h.cum_work")?),
                }))
            }
        }
    }

    /// Reads active-chain blocks observed live (not IBD) at or after `since_unix` for rolling hashrate.
    pub fn list_live_observed_blocks_since(
        &self,
        since_unix: u64,
        limit: usize,
    ) -> Result<Vec<(u64, u64, u64, U512)>, StorageError> {
        self.ensure_usable()?;
        let cap = limit.clamp(1, 2048) as i64;
        let since_i = u64_to_i64(since_unix, "since_unix")?;
        let mut stmt = self.conn.prepare_cached(
            "SELECT bm.height, bm.observed_at_unix, h.timestamp, h.work
             FROM active_chain ac
             JOIN block_meta bm ON bm.block_id = ac.block_id
             JOIN headers h ON h.block_id = ac.block_id
             WHERE bm.observed_live = 1 AND bm.observed_at_unix >= ?1
             ORDER BY bm.height ASC
             LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![since_i, cap], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, Vec<u8>>(3)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (h_i, obs_i, ts_i, w_b) = row?;
            out.push((
                i64_to_u64(h_i, "bm.height")?,
                i64_to_u64(obs_i, "bm.observed_at_unix")?,
                i64_to_u64(ts_i, "h.timestamp")?,
                U512::from_be_bytes_64(&blob_to_64(&w_b, "h.work")?),
            ));
        }
        Ok(out)
    }

    /// Reads the last `limit` active-chain headers' `(height, timestamp, work)` for startup fallback hashrate.
    pub fn list_recent_header_work(
        &self,
        limit: usize,
    ) -> Result<Vec<(u64, u64, U512)>, StorageError> {
        self.ensure_usable()?;
        let cap = limit.clamp(1, 512) as i64;
        let mut stmt = self.conn.prepare_cached(
            "SELECT ac.height, h.timestamp, h.work
             FROM active_chain ac
             JOIN headers h ON h.block_id = ac.block_id
             WHERE ac.height >= 1
             ORDER BY ac.height DESC
             LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![cap], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, Vec<u8>>(2)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (h_i, ts_i, w_b) = row?;
            out.push((
                i64_to_u64(h_i, "ac.height")?,
                i64_to_u64(ts_i, "h.timestamp")?,
                U512::from_be_bytes_64(&blob_to_64(&w_b, "h.work")?),
            ));
        }
        out.reverse();
        Ok(out)
    }
}

impl ChainReadView for SqliteChainStore {
    fn manifest(&self) -> &ChainManifest {
        &self.manifest
    }
    fn tip(&self) -> &TipInfo {
        &self.tip
    }
    fn recent_timestamps(&self) -> Result<Vec<u64>, ConsensusError> {
        self.load_recent_timestamps()
            .map_err(|e| ConsensusError::StateRead(e.to_string()))
    }
    fn total_minted(&self) -> u128 {
        self.total_minted
    }
    fn total_burned(&self) -> u128 {
        self.total_burned
    }
    fn get_utxo(&self, op: &OutPoint) -> Result<Option<UtxoRecord>, ConsensusError> {
        self.get_utxo_point(op)
            .map_err(|e| ConsensusError::StateRead(e.to_string()))
    }
}

/// Bounded undo deserializer shared by `store.rs` and `reorg.rs` (`A-07`).
pub(crate) fn load_undo_bounded(
    conn: &Connection,
    block_id: &Hash384,
) -> Result<BlockUndo, StorageError> {
    type UndoRow = (
        i64,
        Vec<u8>,
        i64,
        Vec<u8>,
        i64,
        i64,
        Vec<u8>,
        i64,
        i64,
        Vec<u8>,
        Vec<u8>,
        Option<i64>,
        i64,
        Vec<u8>,
    );
    let row: Option<UndoRow> = conn
        .query_row(
            "SELECT height, parent_id, applied_ts, prev_tip_id, prev_height, prev_ts,
                    prev_work, prev_daa_elapsed, prev_daa_mtp, prev_minted_u128, prev_burned_u128,
                    evicted_mtp_ts, tx_count, checksum
             FROM undo_blocks WHERE block_id = ?1",
            params![block_id.0.as_slice()],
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
                    r.get(8)?,
                    r.get(9)?,
                    r.get(10)?,
                    r.get(11)?,
                    r.get(12)?,
                    r.get(13)?,
                ))
            },
        )
        .optional()?;
    let Some(meta) = row else {
        return Err(StorageError::Corruption("missing undo_blocks row".into()));
    };
    let tx_count_u64 = i64_to_u64(meta.12, "undo.tx_count")?;
    if tx_count_u64 > MAX_TX_PER_BLOCK as u64 {
        return Err(StorageError::Corruption(format!(
            "undo tx_count {tx_count_u64} exceeds MAX_TX_PER_BLOCK"
        )));
    }
    let tx_count = tx_count_u64 as usize;
    let mut tx_undos = vec![
        TxUndo {
            spent: Vec::new(),
            created: Vec::new()
        };
        tx_count
    ];
    let max_ops = (MAX_INPUTS_PER_BLOCK + MAX_OUTPUTS_PER_BLOCK) as i64;
    let mut stmt = conn.prepare_cached(
        "SELECT tx_ord, op_kind, outpoint, amount, owner, created_height, is_coinbase
         FROM undo_ops WHERE block_id = ?1
         ORDER BY tx_ord ASC, op_kind ASC, op_ord ASC
         LIMIT ?2",
    )?;
    let rows = stmt.query_map(params![block_id.0.as_slice(), max_ops + 1], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, i64>(1)?,
            r.get::<_, Vec<u8>>(2)?,
            r.get::<_, Option<i64>>(3)?,
            r.get::<_, Option<Vec<u8>>>(4)?,
            r.get::<_, Option<i64>>(5)?,
            r.get::<_, Option<i64>>(6)?,
        ))
    })?;
    let mut seen_ops = 0i64;
    let mut spent_total = 0usize;
    let mut created_total = 0usize;
    for row in rows {
        seen_ops += 1;
        if seen_ops > max_ops {
            return Err(StorageError::Corruption(
                "undo_ops row count exceeds block cap".into(),
            ));
        }
        let (tx_ord, kind, op_b, amt, own, ch, cb) = row?;
        let idx = i64_to_u64(tx_ord, "undo_ops.tx_ord")? as usize;
        if idx >= tx_count {
            return Err(StorageError::Corruption(
                "undo_ops.tx_ord out of bounds".into(),
            ));
        }
        let op = OutPoint::from_db_key(&blob_to_52(&op_b, "undo_ops.outpoint")?);
        match kind {
            0 => {
                spent_total += 1;
                if spent_total > MAX_INPUTS_PER_BLOCK {
                    return Err(StorageError::Corruption(
                        "undo spent count exceeds MAX_INPUTS_PER_BLOCK".into(),
                    ));
                }
                let rec = UtxoRecord {
                    amount: i64_to_u64(
                        amt.ok_or_else(|| StorageError::Corruption("null undo amount".into()))?,
                        "undo_ops.amount",
                    )?,
                    owner: blob_to_hash384(
                        own.as_deref()
                            .ok_or_else(|| StorageError::Corruption("null undo owner".into()))?,
                        "undo_ops.owner",
                    )?,
                    created_height: i64_to_u64(
                        ch.ok_or_else(|| StorageError::Corruption("null undo height".into()))?,
                        "undo_ops.created_height",
                    )?,
                    is_coinbase: cb
                        .ok_or_else(|| StorageError::Corruption("null undo coinbase".into()))?
                        != 0,
                };
                tx_undos[idx].spent.push((op, rec));
            }
            1 => {
                created_total += 1;
                if created_total > MAX_OUTPUTS_PER_BLOCK {
                    return Err(StorageError::Corruption(
                        "undo created count exceeds MAX_OUTPUTS_PER_BLOCK".into(),
                    ));
                }
                tx_undos[idx].created.push(op);
            }
            _ => return Err(StorageError::Corruption("invalid undo op_kind".into())),
        }
    }
    let evicted = match meta.11 {
        None => None,
        Some(v) => Some(i64_to_u64(v, "undo.evicted_mtp_ts")?),
    };
    let prev_tip = TipInfo {
        block_id: blob_to_hash384(&meta.3, "undo.prev_tip_id")?,
        height: i64_to_u64(meta.4, "undo.prev_height")?,
        timestamp: i64_to_u64(meta.5, "undo.prev_ts")?,
        work: U512::from_be_bytes_64(&blob_to_64(&meta.6, "undo.prev_work")?),
        daa_clock: DaaClockState {
            elapsed_secs: i64_to_u64(meta.7, "undo.prev_daa_elapsed")?,
            mtp_secs: i64_to_u64(meta.8, "undo.prev_daa_mtp")?,
        },
    };
    let checksum = blob_to_hash384(&meta.13, "undo.checksum")?;
    let undo = BlockUndo::from_verified_parts(
        *block_id,
        i64_to_u64(meta.0, "undo.height")?,
        blob_to_hash384(&meta.1, "undo.parent_id")?,
        i64_to_u64(meta.2, "undo.applied_ts")?,
        prev_tip,
        blob_to_u128(&meta.9, "undo.prev_minted_u128")?,
        blob_to_u128(&meta.10, "undo.prev_burned_u128")?,
        evicted,
        tx_undos,
        Some(checksum),
    )?;
    Ok(undo)
}

/// Applies `delta` inside `BEGIN IMMEDIATE`, reading `owner_index_enabled` fresh from DB (`A-06`).
/// When `block_opt` is `Some`, also atomically populates Schema v3 `tx_index`, `owner_history`
/// (covering ALL v1 and v2 inputs/outputs), and `block_meta`.
pub(crate) fn apply_delta_in_tx(
    tx: &Transaction<'_>,
    delta: &ValidatedBlockDelta,
    block_opt: Option<&Block>,
    observed_at_unix: Option<u64>,
    observed_live: bool,
    expected_version: u64,
    hook: FailpointHook,
) -> Result<bool, StorageError> {
    let (db_tip_b, db_ver_i64, owner_idx_i): (Vec<u8>, i64, i64) = tx.query_row(
        "SELECT active_tip_id, state_version, owner_index_enabled FROM meta WHERE id = 1",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    if db_tip_b.as_slice() != delta.prev_tip.block_id.0
        || i64_to_u64(db_ver_i64, "state_version")? != expected_version
    {
        return Err(StorageError::StaleState);
    }
    let owner_index_enabled = owner_idx_i != 0;

    {
        let mut del_utxo = tx.prepare_cached("DELETE FROM utxo WHERE outpoint = ?1")?;
        let mut del_idx = if owner_index_enabled {
            Some(tx.prepare_cached("DELETE FROM owner_utxos WHERE owner = ?1 AND outpoint = ?2")?)
        } else {
            None
        };
        let mut get_own = if owner_index_enabled {
            Some(tx.prepare_cached("SELECT owner FROM utxo WHERE outpoint = ?1")?)
        } else {
            None
        };
        for op in &delta.net_deleted_from_base {
            let key = op.to_db_key();
            if let (Some(go), Some(di)) = (get_own.as_mut(), del_idx.as_mut()) {
                let own_b: Vec<u8> = go.query_row(params![key.as_slice()], |r| r.get(0))?;
                let c = di.execute(params![own_b.as_slice(), key.as_slice()])?;
                if c != 1 {
                    return Err(StorageError::Corruption(
                        "owner_utxos delete count != 1".into(),
                    ));
                }
            }
            let changed = del_utxo.execute(params![key.as_slice()])?;
            if changed != 1 {
                return Err(StorageError::Corruption("utxo delete count != 1".into()));
            }
        }
    }
    hook.check(Failpoint::AfterSpendDelete)?;

    {
        let mut ins_utxo = tx.prepare_cached(
            "INSERT INTO utxo (outpoint, amount, owner, created_height, is_coinbase)
             VALUES (?1, ?2, ?3, ?4, ?5)",
        )?;
        let mut ins_idx = if owner_index_enabled {
            Some(tx.prepare_cached("INSERT INTO owner_utxos (owner, outpoint) VALUES (?1, ?2)")?)
        } else {
            None
        };
        let mut saw_coinbase = false;
        for (op, rec) in &delta.net_inserted_to_base {
            let key = op.to_db_key();
            ins_utxo.execute(params![
                key.as_slice(),
                u64_to_i64(rec.amount, "utxo.amount")?,
                rec.owner.0.as_slice(),
                u64_to_i64(rec.created_height, "utxo.created_height")?,
                i64::from(rec.is_coinbase),
            ])?;
            if let Some(ii) = ins_idx.as_mut() {
                ii.execute(params![rec.owner.0.as_slice(), key.as_slice()])?;
            }
            if rec.is_coinbase {
                saw_coinbase = true;
            }
        }
        hook.check(Failpoint::AfterOutputInsert)?;
        if saw_coinbase {
            hook.check(Failpoint::AfterCoinbaseInsert)?;
        }
    }

    let hdr_bytes = delta.header.encode();
    let blk_work = delta
        .header
        .target
        .block_work()
        .ok_or(ConsensusError::TargetMismatch)?
        .to_be_bytes_64();
    let cum_work_b = delta.new_tip.work.to_be_bytes_64();
    let new_h = u64_to_i64(delta.new_tip.height, "new_tip.height")?;
    let new_ts = u64_to_i64(delta.new_tip.timestamp, "new_tip.timestamp")?;
    tx.execute(
        "INSERT INTO headers (block_id, parent_id, height, timestamp, raw_hdr, target, work, cum_work, daa_elapsed, daa_mtp, status)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, 2)
         ON CONFLICT(block_id) DO UPDATE SET cum_work = excluded.cum_work, daa_elapsed = excluded.daa_elapsed, daa_mtp = excluded.daa_mtp, status = 2",
        params![
            delta.block_id.0.as_slice(),
            delta.header.parent_id.0.as_slice(),
            new_h,
            new_ts,
            hdr_bytes.as_slice(),
            delta.header.target.0.as_slice(),
            blk_work.as_slice(),
            cum_work_b.as_slice(),
            u64_to_i64(delta.new_tip.daa_clock.elapsed_secs, "new_tip.daa_elapsed")?,
            u64_to_i64(delta.new_tip.daa_clock.mtp_secs, "new_tip.daa_mtp")?,
        ],
    )?;
    tx.execute(
        "INSERT INTO active_chain (height, block_id) VALUES (?1, ?2)",
        params![new_h, delta.block_id.0.as_slice()],
    )?;
    tx.execute(
        "INSERT OR REPLACE INTO blocks (block_id, height, pruned, raw_block) VALUES (?1, ?2, 0, ?3)",
        params![
            delta.block_id.0.as_slice(),
            new_h,
            delta.raw_block_bytes.as_slice()
        ],
    )?;

    // Maintain Schema v3 disk-backed indexes atomically (O04-O06)
    if let Some(block) = block_opt {
        let mut total_fees = 0u64;
        let mut total_burn = 0u64;
        let mut reward_atomic = 0u64;
        let mut miner_owner: Option<[u8; 48]> = None;

        // `undo.tx_undos()` stores normal txs [1..len] at indices 0..len-1, then coinbase at last index.
        let tx_undos = delta.undo.tx_undos();
        let n_txs = block.transactions.len();
        let mut ins_txi = tx.prepare_cached(
            "INSERT OR REPLACE INTO tx_index (txid, block_id, height, tx_ord, tx_kind, fee, burn)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        )?;
        let mut ins_oh = tx.prepare_cached(
            "INSERT OR REPLACE INTO owner_history (owner, height, tx_ord, txid, direction, amount_atomic)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        )?;

        for (ti, btx) in block.transactions.iter().enumerate() {
            let body_bytes = btx.body.encode()?;
            let tid = upow_crypto::tx_id(&body_bytes);
            match &btx.body {
                TxBody::Coinbase(cb) => {
                    reward_atomic = cb.claimed_subsidy.saturating_add(cb.claimed_fee);
                    // A multi-output reward cannot be attributed to the first payee.
                    miner_owner = match cb.outputs.as_slice() {
                        [only] => Some(only.owner.0),
                        _ => None,
                    };
                    ins_txi.execute(params![
                        tid.0.as_slice(),
                        delta.block_id.0.as_slice(),
                        new_h,
                        ti as i64,
                        1i64,
                        0i64,
                        0i64,
                    ])?;
                    // Aggregate incoming amounts per owner for multi-output coinbases
                    let mut rec_by_owner: std::collections::BTreeMap<[u8; 48], u64> =
                        std::collections::BTreeMap::new();
                    for out in &cb.outputs {
                        let e = rec_by_owner.entry(out.owner.0).or_insert(0);
                        *e = e.saturating_add(out.amount);
                    }
                    for (own, amt) in rec_by_owner {
                        ins_oh.execute(params![
                            own.as_slice(),
                            new_h,
                            ti as i64,
                            tid.0.as_slice(),
                            0i64,
                            u64_to_i64(amt, "oh.cb_amount")?,
                        ])?;
                    }
                }
                TxBody::Normal(nb) => {
                    total_fees = total_fees.saturating_add(nb.fee);
                    total_burn = total_burn.saturating_add(nb.burn);
                    ins_txi.execute(params![
                        tid.0.as_slice(),
                        delta.block_id.0.as_slice(),
                        new_h,
                        ti as i64,
                        0i64,
                        u64_to_i64(nb.fee, "tx_index.fee")?,
                        u64_to_i64(nb.burn, "tx_index.burn")?,
                    ])?;
                    // Exact outgoing attribution across BOTH v1 and v2 witnesses via `undo_ops`
                    if ti >= 1 && (ti - 1) < tx_undos.len().saturating_sub(1) {
                        let mut sent_by_owner: std::collections::BTreeMap<[u8; 48], u64> =
                            std::collections::BTreeMap::new();
                        for (_, rec) in &tx_undos[ti - 1].spent {
                            let e = sent_by_owner.entry(rec.owner.0).or_insert(0);
                            *e = e.saturating_add(rec.amount);
                        }
                        for (own, amt) in sent_by_owner {
                            ins_oh.execute(params![
                                own.as_slice(),
                                new_h,
                                ti as i64,
                                tid.0.as_slice(),
                                1i64,
                                u64_to_i64(amt, "oh.sent_amount")?,
                            ])?;
                        }
                    }
                    let mut recv_by_owner: std::collections::BTreeMap<[u8; 48], u64> =
                        std::collections::BTreeMap::new();
                    for out in &nb.outputs {
                        let e = recv_by_owner.entry(out.owner.0).or_insert(0);
                        *e = e.saturating_add(out.amount);
                    }
                    for (own, amt) in recv_by_owner {
                        ins_oh.execute(params![
                            own.as_slice(),
                            new_h,
                            ti as i64,
                            tid.0.as_slice(),
                            0i64,
                            u64_to_i64(amt, "oh.recv_amount")?,
                        ])?;
                    }
                }
            }
        }
        let obs_i64 = match observed_at_unix {
            Some(v) => Some(u64_to_i64(v, "bm.observed_at_unix")?),
            None => None,
        };
        tx.execute(
            "INSERT OR REPLACE INTO block_meta (
                block_id, height, raw_bytes, tx_count, total_fees, total_burn,
                reward_atomic, miner_owner, observed_at_unix, observed_live
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                delta.block_id.0.as_slice(),
                new_h,
                delta.raw_block_bytes.len() as i64,
                n_txs as i64,
                u64_to_i64(total_fees, "bm.total_fees")?,
                u64_to_i64(total_burn, "bm.total_burn")?,
                u64_to_i64(reward_atomic, "bm.reward_atomic")?,
                miner_owner.as_ref().map(|b| b.as_slice()),
                obs_i64,
                i64::from(observed_live),
            ],
        )?;
    }

    let u = &delta.undo;
    let evicted_i64 = match u.evicted_mtp_timestamp() {
        None => None,
        Some(ts) => Some(u64_to_i64(ts, "evicted_mtp_ts")?),
    };
    let prev_minted_i64 = i64::try_from(u.prev_minted()).unwrap_or(i64::MAX);
    let prev_burned_i64 = i64::try_from(u.prev_burned()).unwrap_or(i64::MAX);
    tx.execute(
        "INSERT INTO undo_blocks (
            block_id, height, parent_id, applied_ts, prev_tip_id, prev_height, prev_ts,
            prev_work, prev_daa_elapsed, prev_daa_mtp, prev_minted, prev_burned,
            prev_minted_u128, prev_burned_u128, evicted_mtp_ts, tx_count, checksum
        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)",
        params![
            u.applied_block_id().0.as_slice(),
            u64_to_i64(u.applied_height(), "undo.height")?,
            u.applied_parent_id().0.as_slice(),
            u64_to_i64(u.applied_timestamp(), "undo.applied_ts")?,
            u.prev_tip().block_id.0.as_slice(),
            u64_to_i64(u.prev_tip().height, "undo.prev_height")?,
            u64_to_i64(u.prev_tip().timestamp, "undo.prev_ts")?,
            u.prev_tip().work.to_be_bytes_64().as_slice(),
            u64_to_i64(u.prev_tip().daa_clock.elapsed_secs, "undo.prev_daa_elapsed")?,
            u64_to_i64(u.prev_tip().daa_clock.mtp_secs, "undo.prev_daa_mtp")?,
            prev_minted_i64,
            prev_burned_i64,
            u.prev_minted().to_be_bytes().as_slice(),
            u.prev_burned().to_be_bytes().as_slice(),
            evicted_i64,
            u64_to_i64(u.tx_undos().len() as u64, "undo.tx_count")?,
            u.checksum().0.as_slice(),
        ],
    )?;
    {
        let mut ins_op = tx.prepare_cached(
            "INSERT INTO undo_ops (block_id, tx_ord, op_kind, op_ord, outpoint, amount, owner, created_height, is_coinbase)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        )?;
        for (ti, tu) in u.tx_undos().iter().enumerate() {
            for (oi, (op, rec)) in tu.spent.iter().enumerate() {
                let key = op.to_db_key();
                ins_op.execute(params![
                    u.applied_block_id().0.as_slice(),
                    ti as i64,
                    0i64,
                    oi as i64,
                    key.as_slice(),
                    u64_to_i64(rec.amount, "undo_ops.amount")?,
                    rec.owner.0.as_slice(),
                    u64_to_i64(rec.created_height, "undo_ops.created_height")?,
                    i64::from(rec.is_coinbase),
                ])?;
            }
            for (oi, op) in tu.created.iter().enumerate() {
                let key = op.to_db_key();
                ins_op.execute(params![
                    u.applied_block_id().0.as_slice(),
                    ti as i64,
                    1i64,
                    oi as i64,
                    key.as_slice(),
                    Option::<i64>::None,
                    Option::<Vec<u8>>::None,
                    Option::<i64>::None,
                    Option::<i64>::None,
                ])?;
            }
        }
    }
    hook.check(Failpoint::AfterUndoWrite)?;

    let next_ver = u64_to_i64(
        expected_version
            .checked_add(1)
            .ok_or(StorageError::IntegerRange("state_version"))?,
        "state_version",
    )?;
    let new_minted_i64 = i64::try_from(delta.new_minted).unwrap_or(i64::MAX);
    let new_burned_i64 = i64::try_from(delta.new_burned).unwrap_or(i64::MAX);
    let changed = tx.execute(
        "UPDATE meta SET active_tip_id = ?1, active_height = ?2, active_timestamp = ?3,
                         active_work = ?4, active_daa_elapsed = ?5, active_daa_mtp = ?6,
                         total_minted = ?7, total_burned = ?8,
                         total_minted_u128 = ?9, total_burned_u128 = ?10, state_version = ?11
         WHERE id = 1 AND state_version = ?12",
        params![
            delta.new_tip.block_id.0.as_slice(),
            new_h,
            new_ts,
            cum_work_b.as_slice(),
            u64_to_i64(delta.new_tip.daa_clock.elapsed_secs, "new_tip.daa_elapsed")?,
            u64_to_i64(delta.new_tip.daa_clock.mtp_secs, "new_tip.daa_mtp")?,
            new_minted_i64,
            new_burned_i64,
            delta.new_minted.to_be_bytes().as_slice(),
            delta.new_burned.to_be_bytes().as_slice(),
            next_ver,
            u64_to_i64(expected_version, "expected_version")?,
        ],
    )?;
    if changed != 1 {
        return Err(StorageError::StaleState);
    }
    hook.check(Failpoint::AfterTipUpdate)?;
    Ok(owner_index_enabled)
}

pub(crate) fn apply_undo_in_tx(
    tx: &Transaction<'_>,
    undo: &BlockUndo,
    expected_version: u64,
    hook: FailpointHook,
) -> Result<bool, StorageError> {
    let (db_tip_b, db_ver_i64, owner_idx_i): (Vec<u8>, i64, i64) = tx.query_row(
        "SELECT active_tip_id, state_version, owner_index_enabled FROM meta WHERE id = 1",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    if db_tip_b.as_slice() != undo.applied_block_id().0
        || i64_to_u64(db_ver_i64, "state_version")? != expected_version
    {
        return Err(StorageError::StaleState);
    }
    let owner_index_enabled = owner_idx_i != 0;

    for tu in undo.tx_undos().iter().rev() {
        for op in &tu.created {
            let key = op.to_db_key();
            if owner_index_enabled {
                let own_b: Vec<u8> = tx.query_row(
                    "SELECT owner FROM utxo WHERE outpoint = ?1",
                    params![key.as_slice()],
                    |r| r.get(0),
                )?;
                let c = tx.execute(
                    "DELETE FROM owner_utxos WHERE owner = ?1 AND outpoint = ?2",
                    params![own_b.as_slice(), key.as_slice()],
                )?;
                if c != 1 {
                    return Err(StorageError::Corruption(
                        "owner_utxos undo delete != 1".into(),
                    ));
                }
            }
            let c = tx.execute(
                "DELETE FROM utxo WHERE outpoint = ?1",
                params![key.as_slice()],
            )?;
            if c != 1 {
                return Err(StorageError::Corruption("utxo undo delete != 1".into()));
            }
        }
        for (op, rec) in &tu.spent {
            let key = op.to_db_key();
            tx.execute(
                "INSERT INTO utxo (outpoint, amount, owner, created_height, is_coinbase)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    key.as_slice(),
                    u64_to_i64(rec.amount, "utxo.amount")?,
                    rec.owner.0.as_slice(),
                    u64_to_i64(rec.created_height, "utxo.created_height")?,
                    i64::from(rec.is_coinbase),
                ],
            )?;
            if owner_index_enabled {
                tx.execute(
                    "INSERT INTO owner_utxos (owner, outpoint) VALUES (?1, ?2)",
                    params![rec.owner.0.as_slice(), key.as_slice()],
                )?;
            }
        }
    }

    let applied_h = u64_to_i64(undo.applied_height(), "undo.applied_height")?;
    let c = tx.execute(
        "DELETE FROM active_chain WHERE height = ?1 AND block_id = ?2",
        params![applied_h, undo.applied_block_id().0.as_slice()],
    )?;
    if c != 1 {
        return Err(StorageError::Corruption(
            "active_chain undo delete != 1".into(),
        ));
    }
    tx.execute(
        "DELETE FROM undo_ops WHERE block_id = ?1",
        params![undo.applied_block_id().0.as_slice()],
    )?;
    tx.execute(
        "DELETE FROM undo_blocks WHERE block_id = ?1",
        params![undo.applied_block_id().0.as_slice()],
    )?;
    hook.check(Failpoint::AfterUndoWrite)?;

    // Reverse Schema v3 indexes atomically for the undone block
    tx.execute(
        "DELETE FROM tx_index WHERE block_id = ?1",
        params![undo.applied_block_id().0.as_slice()],
    )?;
    tx.execute(
        "DELETE FROM owner_history WHERE height = ?1",
        params![applied_h],
    )?;
    tx.execute(
        "DELETE FROM block_meta WHERE block_id = ?1",
        params![undo.applied_block_id().0.as_slice()],
    )?;

    let next_ver = u64_to_i64(
        expected_version
            .checked_add(1)
            .ok_or(StorageError::IntegerRange("state_version"))?,
        "state_version",
    )?;
    let prev_tip = undo.prev_tip();
    let prev_minted_i64 = i64::try_from(undo.prev_minted()).unwrap_or(i64::MAX);
    let prev_burned_i64 = i64::try_from(undo.prev_burned()).unwrap_or(i64::MAX);
    let changed = tx.execute(
        "UPDATE meta SET active_tip_id = ?1, active_height = ?2, active_timestamp = ?3,
                         active_work = ?4, active_daa_elapsed = ?5, active_daa_mtp = ?6,
                         total_minted = ?7, total_burned = ?8,
                         total_minted_u128 = ?9, total_burned_u128 = ?10, state_version = ?11
         WHERE id = 1 AND state_version = ?12",
        params![
            prev_tip.block_id.0.as_slice(),
            u64_to_i64(prev_tip.height, "prev_tip.height")?,
            u64_to_i64(prev_tip.timestamp, "prev_tip.timestamp")?,
            prev_tip.work.to_be_bytes_64().as_slice(),
            u64_to_i64(prev_tip.daa_clock.elapsed_secs, "prev_tip.daa_elapsed")?,
            u64_to_i64(prev_tip.daa_clock.mtp_secs, "prev_tip.daa_mtp")?,
            prev_minted_i64,
            prev_burned_i64,
            undo.prev_minted().to_be_bytes().as_slice(),
            undo.prev_burned().to_be_bytes().as_slice(),
            next_ver,
            u64_to_i64(expected_version, "expected_version")?,
        ],
    )?;
    if changed != 1 {
        return Err(StorageError::StaleState);
    }
    hook.check(Failpoint::AfterTipUpdate)?;
    Ok(owner_index_enabled)
}

pub(crate) fn blob_to_hash384(b: &[u8], field: &'static str) -> Result<Hash384, StorageError> {
    if b.len() != 48 {
        return Err(StorageError::Corruption(format!(
            "invalid 48 B blob for {field}"
        )));
    }
    let mut out = [0u8; 48];
    out.copy_from_slice(b);
    Ok(Hash384(out))
}

pub(crate) fn blob_to_52(
    b: &[u8],
    field: &'static str,
) -> Result<[u8; OUTPOINT_ENCODED_LEN], StorageError> {
    if b.len() != OUTPOINT_ENCODED_LEN {
        return Err(StorageError::Corruption(format!(
            "invalid 52 B blob for {field}"
        )));
    }
    let mut out = [0u8; OUTPOINT_ENCODED_LEN];
    out.copy_from_slice(b);
    Ok(out)
}

pub(crate) fn blob_to_64(b: &[u8], field: &'static str) -> Result<[u8; 64], StorageError> {
    if b.len() != 64 {
        return Err(StorageError::Corruption(format!(
            "invalid 64 B blob for {field}"
        )));
    }
    let mut out = [0u8; 64];
    out.copy_from_slice(b);
    Ok(out)
}

pub(crate) fn blob_to_u128(b: &[u8], field: &'static str) -> Result<u128, StorageError> {
    if b.len() != 16 {
        return Err(StorageError::Corruption(format!(
            "invalid 16 B blob for {field}"
        )));
    }
    let mut out = [0u8; 16];
    out.copy_from_slice(b);
    Ok(u128::from_be_bytes(out))
}

/// R20: SQLite files total (`DB + WAL + SHM`), excluding temporary spool.
pub fn compute_sqlite_files_bytes(db_bytes: u64, wal_bytes: u64, shm_bytes: u64) -> u64 {
    db_bytes.saturating_add(wal_bytes).saturating_add(shm_bytes)
}

/// R20: Combined storage total (`SQLite files + spool`), counting spool exactly once.
pub fn compute_total_storage_bytes(sqlite_files_bytes: u64, spool_bytes: u64) -> u64 {
    sqlite_files_bytes.saturating_add(spool_bytes)
}

/// R20: Classifies effective block-body retention separately from owner indexing.
pub fn effective_retention_mode(
    archive_enabled: bool,
    pruned_below_height: u64,
    pruned_block_count: u64,
) -> &'static str {
    let has_pruned = pruned_below_height > 0 || pruned_block_count > 0;
    if archive_enabled {
        if has_pruned {
            "archive_with_prior_pruning"
        } else {
            "archive"
        }
    } else {
        "pruned"
    }
}

#[cfg(test)]
mod r20_storage_tests {
    use super::*;

    #[test]
    fn r20_byte_reconciliation_and_retention_modes() {
        let sqlite = compute_sqlite_files_bytes(4096, 1024, 512);
        assert_eq!(sqlite, 5632);
        let total = compute_total_storage_bytes(sqlite, 2048);
        assert_eq!(total, 7680);

        assert_eq!(effective_retention_mode(true, 0, 0), "archive");
        assert_eq!(effective_retention_mode(true, 10, 0), "archive_with_prior_pruning");
        assert_eq!(effective_retention_mode(true, 0, 3), "archive_with_prior_pruning");
        assert_eq!(effective_retention_mode(false, 0, 0), "pruned");
        assert_eq!(effective_retention_mode(false, 512, 100), "pruned");
    }
}
