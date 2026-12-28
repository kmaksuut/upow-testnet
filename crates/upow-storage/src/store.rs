//! Core durable SQLite WAL chain store (`SqliteChainStore`, Phase 8.4A hardened).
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
    expected_next_target, plan_block_transition, precheck_block_before_pow,
    validate_undo_preconditions, BlockUndo, ChainManifest, ChainReadView, ConsensusError,
    StateFingerprintHasher, TipInfo, TxUndo, UtxoRecord, ValidatedBlockDelta,
};
use upow_pow::{verify_consensus_header_pow, ConsensusPowScratch};
use upow_primitives::{
    Block, BlockHeader, Hash384, OutPoint, Target256, MAX_INPUTS_PER_BLOCK, MAX_OUTPUTS_PER_BLOCK,
    MAX_TX_PER_BLOCK, MTP_WINDOW, OUTPOINT_ENCODED_LEN, U512,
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
    pub total_minted: u64,
    pub total_burned: u64,
    pub db_file_bytes: u64,
    pub wal_file_bytes: u64,
    pub shm_file_bytes: u64,
    pub page_size: u64,
    pub page_count: u64,
    pub freelist_count: u64,
    pub allocated_bytes: u64,
    pub reusable_bytes: u64,
    pub spool_bytes: u64,
    pub owner_index_enabled: bool,
}

pub struct SqliteChainStore {
    pub(crate) conn: Connection,
    pub(crate) _writer_lock: Option<DirWriterLock>,
    pub(crate) read_only: bool,
    pub(crate) poisoned: bool,
    pub(crate) db_path: PathBuf,
    pub(crate) manifest: ChainManifest,
    pub(crate) tip: TipInfo,
    pub(crate) total_minted: u64,
    pub(crate) total_burned: u64,
    pub(crate) state_version: u64,
    pub(crate) storage_revision: u64,
    pub(crate) pruned_below_height: u64,
    pub(crate) owner_index_enabled: bool,
    pub(crate) db_role: DbRole,
    pub(crate) validation_origin: ValidationOrigin,
    pub(crate) failpoint: FailpointHook,
}

impl SqliteChainStore {
    /// Opens (or initializes with genesis) the `UPOW-DEVNET-0.8-A` live SQLite WAL store.
    /// Rejects `BenchmarkSynthetic` DBs (`A-10`) and acquires exclusive OS writer lock (`A-06`).
    pub fn open_devnet(
        path: &Path,
        profile: StorageProfile,
        owner_index_enabled: bool,
    ) -> Result<Self, StorageError> {
        let store = Self::open_with_manifest_and_role(
            path,
            ChainManifest::devnet_08_a(),
            upow_consensus::devnet_genesis_block(),
            profile,
            owner_index_enabled,
            DbRole::DevnetLive,
            ValidationOrigin::GenesisReplay,
            FailpointHook::none(),
        )?;
        if store.db_role == DbRole::BenchmarkSynthetic {
            return Err(StorageError::BenchmarkDbRejected);
        }
        Ok(store)
    }

    /// Opens a synthetic benchmark database explicitly tagged `DbRole::BenchmarkSynthetic` (`A-10`).
    /// Cannot be opened via `open_devnet()`.
    pub fn open_benchmark_synthetic(
        path: &Path,
        profile: StorageProfile,
    ) -> Result<Self, StorageError> {
        Self::open_with_manifest_and_role(
            path,
            ChainManifest::devnet_08_a(),
            upow_consensus::devnet_genesis_block(),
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
            DbRole::DevnetLive,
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
                    total_minted, total_burned, state_version, storage_revision,
                    pruned_below_height, owner_index_enabled, db_role, validation_origin
                ) VALUES (1, ?1, ?2, ?3, ?4, ?5, ?6, ?7, 0, ?5, ?8, 0, 0, 0, 0, 0, ?9, ?10, ?11)",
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
                ],
            )?;
            tx.execute(
                "INSERT INTO headers (block_id, parent_id, height, timestamp, raw_hdr, target, work, cum_work, status)
                 VALUES (?1, ?2, 0, ?3, ?4, ?5, ?6, ?6, 2)",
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
            i64,
            i64,
            i64,
            i64,
            String,
            String,
        );
        let row: MetaRow = self.conn.query_row(
            "SELECT active_tip_id, active_height, active_timestamp, active_work,
                    total_minted, total_burned, state_version, storage_revision,
                    pruned_below_height, owner_index_enabled, db_role, validation_origin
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
        };
        self.total_minted = i64_to_u64(row.4, "total_minted")?;
        self.total_burned = i64_to_u64(row.5, "total_burned")?;
        self.state_version = i64_to_u64(row.6, "state_version")?;
        self.storage_revision = i64_to_u64(row.7, "storage_revision")?;
        self.pruned_below_height = i64_to_u64(row.8, "pruned_below_height")?;
        self.owner_index_enabled = row.9 != 0;
        self.db_role = DbRole::parse(&row.10)?;
        self.validation_origin = ValidationOrigin::parse(&row.11)?;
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
    pub fn circulating(&self) -> u64 {
        self.total_minted - self.total_burned
    }

    pub fn expected_next_target(&self) -> Target256 {
        expected_next_target(
            self.tip.height.saturating_add(1),
            self.tip.height,
            self.tip.timestamp,
            self.manifest.genesis_timestamp,
            self.manifest.pow_limit,
        )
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
        let (tip_id_b, tip_h_i, tip_ts_i, tip_w_b, minted_i, burned_i): (
            Vec<u8>,
            i64,
            i64,
            Vec<u8>,
            i64,
            i64,
        ) = tx.query_row(
            "SELECT active_tip_id, active_height, active_timestamp, active_work, total_minted, total_burned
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
                ))
            },
        )?;
        let tip = TipInfo {
            block_id: blob_to_hash384(&tip_id_b, "active_tip_id")?,
            height: i64_to_u64(tip_h_i, "active_height")?,
            timestamp: i64_to_u64(tip_ts_i, "active_timestamp")?,
            work: U512::from_be_bytes_64(&blob_to_64(&tip_w_b, "active_work")?),
        };
        let minted = i64_to_u64(minted_i, "total_minted")?;
        let burned = i64_to_u64(burned_i, "total_burned")?;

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
        let mut hasher =
            StateFingerprintHasher::new(&self.manifest, &tip, minted, burned, &recent, count)?;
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
        self.ensure_writable()?;
        let (_raw, exp_target, _tids, _wids) = precheck_block_before_pow(self, block)?;
        let token = verify_consensus_header_pow(
            &block.header,
            &exp_target,
            &self.manifest.pow_limit,
            &self.manifest.chain_id,
            scratch,
        )?;
        let delta = plan_block_transition(self, block, &token)?;
        let observed_version = self.state_version;
        self.commit_delta(delta, observed_version)
    }

    #[cfg(feature = "test-harness")]
    pub fn apply_block_for_sim_harness_only(
        &mut self,
        block: &Block,
    ) -> Result<BlockUndo, StorageError> {
        self.ensure_writable()?;
        let delta = upow_consensus::sim_harness::plan_sim_block(self, block)?;
        let observed_version = self.state_version;
        self.commit_delta(delta, observed_version)
    }

    pub(crate) fn commit_delta(
        &mut self,
        delta: ValidatedBlockDelta,
        observed_version: u64,
    ) -> Result<BlockUndo, StorageError> {
        self.ensure_writable()?;
        let hook = self.failpoint;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        hook.check(Failpoint::AfterBegin)?;

        let owner_idx = apply_delta_in_tx(&tx, &delta, observed_version, hook)?;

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
        let file_len = |p: PathBuf| std::fs::metadata(p).map(|m| m.len()).unwrap_or(0);
        let base = self.db_path.to_string_lossy();
        let spool_dir = self
            .db_path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join("spool");
        let spool_bytes: u64 = std::fs::read_dir(&spool_dir)
            .ok()
            .into_iter()
            .flatten()
            .filter_map(|e| e.ok())
            .filter_map(|e| e.metadata().ok().map(|m| m.len()))
            .sum();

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
            db_file_bytes: file_len(self.db_path.clone()),
            wal_file_bytes: file_len(PathBuf::from(format!("{base}-wal"))),
            shm_file_bytes: file_len(PathBuf::from(format!("{base}-shm"))),
            page_size,
            page_count,
            freelist_count,
            allocated_bytes: page_count.saturating_mul(page_size),
            reusable_bytes: freelist_count.saturating_mul(page_size),
            spool_bytes,
            owner_index_enabled: self.owner_index_enabled,
        })
    }

    pub fn get_header(&self, block_id: &Hash384) -> Result<Option<BlockHeader>, StorageError> {
        Ok(self.get_header_info(block_id)?.map(|i| i.header))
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
    fn total_minted(&self) -> u64 {
        self.total_minted
    }
    fn total_burned(&self) -> u64 {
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
        Option<i64>,
        i64,
        Vec<u8>,
    );
    let row: Option<UndoRow> = conn
        .query_row(
            "SELECT height, parent_id, applied_ts, prev_tip_id, prev_height, prev_ts,
                    prev_work, prev_minted, prev_burned, evicted_mtp_ts, tx_count, checksum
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
                ))
            },
        )
        .optional()?;
    let Some(meta) = row else {
        return Err(StorageError::Corruption("missing undo_blocks row".into()));
    };
    let tx_count_u64 = i64_to_u64(meta.10, "undo.tx_count")?;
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
    let evicted = match meta.9 {
        None => None,
        Some(v) => Some(i64_to_u64(v, "undo.evicted_mtp_ts")?),
    };
    let prev_tip = TipInfo {
        block_id: blob_to_hash384(&meta.3, "undo.prev_tip_id")?,
        height: i64_to_u64(meta.4, "undo.prev_height")?,
        timestamp: i64_to_u64(meta.5, "undo.prev_ts")?,
        work: U512::from_be_bytes_64(&blob_to_64(&meta.6, "undo.prev_work")?),
    };
    let checksum = blob_to_hash384(&meta.11, "undo.checksum")?;
    let undo = BlockUndo::from_verified_parts(
        *block_id,
        i64_to_u64(meta.0, "undo.height")?,
        blob_to_hash384(&meta.1, "undo.parent_id")?,
        i64_to_u64(meta.2, "undo.applied_ts")?,
        prev_tip,
        i64_to_u64(meta.7, "undo.prev_minted")?,
        i64_to_u64(meta.8, "undo.prev_burned")?,
        evicted,
        tx_undos,
        Some(checksum),
    )?;
    Ok(undo)
}

/// Applies `delta` inside `BEGIN IMMEDIATE`, reading `owner_index_enabled` fresh from DB (`A-06`).
pub(crate) fn apply_delta_in_tx(
    tx: &Transaction<'_>,
    delta: &ValidatedBlockDelta,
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
        "INSERT INTO headers (block_id, parent_id, height, timestamp, raw_hdr, target, work, cum_work, status)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 2)
         ON CONFLICT(block_id) DO UPDATE SET cum_work = excluded.cum_work, status = 2",
        params![
            delta.block_id.0.as_slice(),
            delta.header.parent_id.0.as_slice(),
            new_h,
            new_ts,
            hdr_bytes.as_slice(),
            delta.header.target.0.as_slice(),
            blk_work.as_slice(),
            cum_work_b.as_slice(),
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

    let u = &delta.undo;
    let evicted_i64 = match u.evicted_mtp_timestamp() {
        None => None,
        Some(ts) => Some(u64_to_i64(ts, "evicted_mtp_ts")?),
    };
    tx.execute(
        "INSERT INTO undo_blocks (
            block_id, height, parent_id, applied_ts, prev_tip_id, prev_height, prev_ts,
            prev_work, prev_minted, prev_burned, evicted_mtp_ts, tx_count, checksum
        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
        params![
            u.applied_block_id().0.as_slice(),
            u64_to_i64(u.applied_height(), "undo.height")?,
            u.applied_parent_id().0.as_slice(),
            u64_to_i64(u.applied_timestamp(), "undo.applied_ts")?,
            u.prev_tip().block_id.0.as_slice(),
            u64_to_i64(u.prev_tip().height, "undo.prev_height")?,
            u64_to_i64(u.prev_tip().timestamp, "undo.prev_ts")?,
            u.prev_tip().work.to_be_bytes_64().as_slice(),
            u64_to_i64(u.prev_minted(), "undo.prev_minted")?,
            u64_to_i64(u.prev_burned(), "undo.prev_burned")?,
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
    let changed = tx.execute(
        "UPDATE meta SET active_tip_id = ?1, active_height = ?2, active_timestamp = ?3,
                         active_work = ?4, total_minted = ?5, total_burned = ?6, state_version = ?7
         WHERE id = 1 AND state_version = ?8",
        params![
            delta.new_tip.block_id.0.as_slice(),
            new_h,
            new_ts,
            cum_work_b.as_slice(),
            u64_to_i64(delta.new_minted, "new_minted")?,
            u64_to_i64(delta.new_burned, "new_burned")?,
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

    let next_ver = u64_to_i64(
        expected_version
            .checked_add(1)
            .ok_or(StorageError::IntegerRange("state_version"))?,
        "state_version",
    )?;
    let prev_tip = undo.prev_tip();
    let changed = tx.execute(
        "UPDATE meta SET active_tip_id = ?1, active_height = ?2, active_timestamp = ?3,
                         active_work = ?4, total_minted = ?5, total_burned = ?6, state_version = ?7
         WHERE id = 1 AND state_version = ?8",
        params![
            prev_tip.block_id.0.as_slice(),
            u64_to_i64(prev_tip.height, "prev_tip.height")?,
            u64_to_i64(prev_tip.timestamp, "prev_tip.timestamp")?,
            prev_tip.work.to_be_bytes_64().as_slice(),
            u64_to_i64(undo.prev_minted(), "prev_minted")?,
            u64_to_i64(undo.prev_burned(), "prev_burned")?,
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
