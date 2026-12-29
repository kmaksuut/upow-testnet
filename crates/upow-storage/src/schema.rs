//! SQLite WAL schema v2, DB roles/provenance, resource profiles, and v1->v2 migration
//! (`UPOW-STORAGE-v2`).

use rusqlite::{params, Connection, TransactionBehavior};
use upow_consensus::ChainManifest;
use upow_primitives::{Target256, MAX_AMOUNT, U512};

use crate::error::{u64_to_i64, StorageError};
use crate::failpoint::{Failpoint, FailpointHook};

pub const SCHEMA_VERSION: u32 = 3;
pub const MIN_PRUNE_HORIZON: u64 = 512;

/// Explicit database role separating live network state from synthetic/quarantined DBs (A-10).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DbRole {
    PilotLive,
    BenchmarkSynthetic,
    RestoredLocalBackup,
    QuarantinedV1,
}

impl DbRole {
    pub fn as_str(&self) -> &'static str {
        match self {
            DbRole::PilotLive => "pilot_live",
            DbRole::BenchmarkSynthetic => "benchmark_synthetic",
            DbRole::RestoredLocalBackup => "restored_local_backup",
            DbRole::QuarantinedV1 => "quarantined_v1",
        }
    }

    pub fn parse(s: &str) -> Result<Self, StorageError> {
        match s {
            "pilot_live" => Ok(DbRole::PilotLive),
            "benchmark_synthetic" => Ok(DbRole::BenchmarkSynthetic),
            "restored_local_backup" => Ok(DbRole::RestoredLocalBackup),
            "quarantined_v1" => Ok(DbRole::QuarantinedV1),
            other => Err(StorageError::Corruption(format!(
                "unknown db_role: {other}"
            ))),
        }
    }
}

/// Explicit provenance of how the local DB reached its current state (A-03 / C1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ValidationOrigin {
    GenesisReplay,
    LocallyTrustedBackup,
    Quarantined,
    BenchmarkSynthetic,
}

impl ValidationOrigin {
    pub fn as_str(&self) -> &'static str {
        match self {
            ValidationOrigin::GenesisReplay => "genesis_replay",
            ValidationOrigin::LocallyTrustedBackup => "locally_trusted_backup",
            ValidationOrigin::Quarantined => "quarantined",
            ValidationOrigin::BenchmarkSynthetic => "benchmark_synthetic",
        }
    }

    pub fn parse(s: &str) -> Result<Self, StorageError> {
        match s {
            "genesis_replay" => Ok(ValidationOrigin::GenesisReplay),
            "locally_trusted_backup" => Ok(ValidationOrigin::LocallyTrustedBackup),
            "quarantined" => Ok(ValidationOrigin::Quarantined),
            "benchmark_synthetic" => Ok(ValidationOrigin::BenchmarkSynthetic),
            other => Err(StorageError::Corruption(format!(
                "unknown validation_origin: {other}"
            ))),
        }
    }

    pub fn may_serve_or_mine(&self) -> bool {
        matches!(
            self,
            ValidationOrigin::GenesisReplay | ValidationOrigin::LocallyTrustedBackup
        )
    }
}

/// Local SQLite resource profile (never alters consensus parameters!).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StorageProfile {
    LowMem1GiB,
    Balanced2GiB,
    Desktop,
}

impl StorageProfile {
    pub fn cache_kib(&self) -> i64 {
        match self {
            StorageProfile::LowMem1GiB => 16_384,
            StorageProfile::Balanced2GiB => 32_768,
            StorageProfile::Desktop => 65_536,
        }
    }

    pub fn default_spool_bytes(&self) -> u64 {
        match self {
            StorageProfile::LowMem1GiB => 128 * 1024 * 1024,
            StorageProfile::Balanced2GiB => 256 * 1024 * 1024,
            StorageProfile::Desktop => 512 * 1024 * 1024,
        }
    }

    pub fn name(&self) -> &'static str {
        match self {
            StorageProfile::LowMem1GiB => "low-mem-1gib",
            StorageProfile::Balanced2GiB => "balanced-2gib",
            StorageProfile::Desktop => "desktop",
        }
    }
}

pub fn configure_connection(
    conn: &Connection,
    profile: StorageProfile,
) -> Result<(), StorageError> {
    conn.busy_timeout(std::time::Duration::from_millis(5_000))?;
    let cache = -profile.cache_kib();
    conn.execute_batch(&format!(
        "PRAGMA journal_mode = WAL;
         PRAGMA synchronous = FULL;
         PRAGMA foreign_keys = ON;
         PRAGMA temp_store = FILE;
         PRAGMA mmap_size = 0;
         PRAGMA cache_size = {cache};"
    ))?;
    Ok(())
}

pub fn configure_readonly_connection(
    conn: &Connection,
    profile: StorageProfile,
) -> Result<(), StorageError> {
    conn.busy_timeout(std::time::Duration::from_millis(2_000))?;
    let cache = -(profile.cache_kib().min(8_192));
    conn.execute_batch(&format!(
        "PRAGMA query_only = ON;
         PRAGMA foreign_keys = ON;
         PRAGMA temp_store = FILE;
         PRAGMA mmap_size = 0;
         PRAGMA cache_size = {cache};"
    ))?;
    Ok(())
}

pub fn init_schema(conn: &Connection) -> Result<(), StorageError> {
    let max_amt = u64_to_i64(MAX_AMOUNT, "MAX_AMOUNT")?;
    conn.execute_batch(&format!(
        "CREATE TABLE IF NOT EXISTS meta (
            id                  INTEGER PRIMARY KEY CHECK (id = 1),
            schema_version      INTEGER NOT NULL,
            network_name        TEXT    NOT NULL,
            chain_id            BLOB    NOT NULL CHECK (length(chain_id) = 32),
            genesis_id          BLOB    NOT NULL CHECK (length(genesis_id) = 48),
            genesis_timestamp   INTEGER NOT NULL CHECK (genesis_timestamp >= 0),
            pow_limit           BLOB    NOT NULL CHECK (length(pow_limit) = 32),
            active_tip_id       BLOB    NOT NULL CHECK (length(active_tip_id) = 48),
            active_height       INTEGER NOT NULL CHECK (active_height >= 0),
            active_timestamp    INTEGER NOT NULL CHECK (active_timestamp >= 0),
            active_work         BLOB    NOT NULL CHECK (length(active_work) = 64),
            active_daa_elapsed  INTEGER NOT NULL DEFAULT 0 CHECK (active_daa_elapsed >= 0),
            active_daa_mtp      INTEGER NOT NULL DEFAULT 0 CHECK (active_daa_mtp >= 0),
            total_minted        INTEGER NOT NULL CHECK (total_minted >= 0),
            total_burned        INTEGER NOT NULL CHECK (total_burned >= 0),
            total_minted_u128   BLOB    NOT NULL DEFAULT X'00000000000000000000000000000000' CHECK (length(total_minted_u128) = 16),
            total_burned_u128   BLOB    NOT NULL DEFAULT X'00000000000000000000000000000000' CHECK (length(total_burned_u128) = 16),
            state_version       INTEGER NOT NULL CHECK (state_version >= 0),
            storage_revision    INTEGER NOT NULL DEFAULT 0 CHECK (storage_revision >= 0),
            pruned_below_height INTEGER NOT NULL CHECK (pruned_below_height >= 0),
            owner_index_enabled INTEGER NOT NULL CHECK (owner_index_enabled IN (0, 1)),
            db_role             TEXT    NOT NULL DEFAULT 'pilot_live',
            validation_origin   TEXT    NOT NULL DEFAULT 'genesis_replay'
        );

        CREATE TABLE IF NOT EXISTS utxo (
            outpoint       BLOB    PRIMARY KEY CHECK (length(outpoint) = 52),
            amount         INTEGER NOT NULL CHECK (amount > 0 AND amount <= {max_amt}),
            owner          BLOB    NOT NULL CHECK (length(owner) = 48),
            created_height INTEGER NOT NULL CHECK (created_height >= 0),
            is_coinbase    INTEGER NOT NULL CHECK (is_coinbase IN (0, 1))
        ) WITHOUT ROWID;

        CREATE TABLE IF NOT EXISTS headers (
            block_id    BLOB    PRIMARY KEY CHECK (length(block_id) = 48),
            parent_id   BLOB    NOT NULL CHECK (length(parent_id) = 48),
            height      INTEGER NOT NULL CHECK (height >= 0),
            timestamp   INTEGER NOT NULL CHECK (timestamp >= 0),
            raw_hdr     BLOB    NOT NULL CHECK (length(raw_hdr) = 234),
            target      BLOB    NOT NULL CHECK (length(target) = 32),
            work        BLOB    NOT NULL CHECK (length(work) = 64),
            cum_work    BLOB    NOT NULL DEFAULT X'00000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000' CHECK (length(cum_work) = 64),
            daa_elapsed INTEGER NOT NULL DEFAULT 0 CHECK (daa_elapsed >= 0),
            daa_mtp     INTEGER NOT NULL DEFAULT 0 CHECK (daa_mtp >= 0),
            status      INTEGER NOT NULL CHECK (status IN (1, 2, 3))
        ) WITHOUT ROWID;

        CREATE TABLE IF NOT EXISTS active_chain (
            height   INTEGER PRIMARY KEY CHECK (height >= 0),
            block_id BLOB    NOT NULL UNIQUE CHECK (length(block_id) = 48)
        );

        CREATE TABLE IF NOT EXISTS blocks (
            block_id  BLOB    PRIMARY KEY CHECK (length(block_id) = 48),
            height    INTEGER NOT NULL CHECK (height >= 0),
            pruned    INTEGER NOT NULL CHECK (pruned IN (0, 1)),
            raw_block BLOB
        ) WITHOUT ROWID;

        CREATE TABLE IF NOT EXISTS undo_blocks (
            block_id         BLOB    PRIMARY KEY CHECK (length(block_id) = 48),
            height           INTEGER NOT NULL CHECK (height >= 1),
            parent_id        BLOB    NOT NULL CHECK (length(parent_id) = 48),
            applied_ts       INTEGER NOT NULL CHECK (applied_ts >= 0),
            prev_tip_id      BLOB    NOT NULL CHECK (length(prev_tip_id) = 48),
            prev_height      INTEGER NOT NULL CHECK (prev_height >= 0),
            prev_ts          INTEGER NOT NULL CHECK (prev_ts >= 0),
            prev_work        BLOB    NOT NULL CHECK (length(prev_work) = 64),
            prev_daa_elapsed INTEGER NOT NULL DEFAULT 0 CHECK (prev_daa_elapsed >= 0),
            prev_daa_mtp     INTEGER NOT NULL DEFAULT 0 CHECK (prev_daa_mtp >= 0),
            prev_minted      INTEGER NOT NULL CHECK (prev_minted >= 0),
            prev_burned      INTEGER NOT NULL CHECK (prev_burned >= 0),
            prev_minted_u128 BLOB    NOT NULL DEFAULT X'00000000000000000000000000000000' CHECK (length(prev_minted_u128) = 16),
            prev_burned_u128 BLOB    NOT NULL DEFAULT X'00000000000000000000000000000000' CHECK (length(prev_burned_u128) = 16),
            evicted_mtp_ts   INTEGER,
            tx_count         INTEGER NOT NULL CHECK (tx_count >= 0),
            checksum         BLOB    NOT NULL CHECK (length(checksum) = 48)
        ) WITHOUT ROWID;

        CREATE TABLE IF NOT EXISTS undo_ops (
            block_id       BLOB    NOT NULL CHECK (length(block_id) = 48),
            tx_ord         INTEGER NOT NULL CHECK (tx_ord >= 0),
            op_kind        INTEGER NOT NULL CHECK (op_kind IN (0, 1)),
            op_ord         INTEGER NOT NULL CHECK (op_ord >= 0),
            outpoint       BLOB    NOT NULL CHECK (length(outpoint) = 52),
            amount         INTEGER,
            owner          BLOB,
            created_height INTEGER,
            is_coinbase    INTEGER,
            PRIMARY KEY (block_id, tx_ord, op_kind, op_ord)
        ) WITHOUT ROWID;

        CREATE TABLE IF NOT EXISTS owner_utxos (
            owner    BLOB NOT NULL CHECK (length(owner) = 48),
            outpoint BLOB NOT NULL CHECK (length(outpoint) = 52),
            PRIMARY KEY (owner, outpoint)
        ) WITHOUT ROWID;

        -- Schema v3 disk-backed, reorg-aware archive/explorer indexes (O04-O06)
        CREATE TABLE IF NOT EXISTS tx_index (
            txid     BLOB    PRIMARY KEY CHECK (length(txid) = 48),
            block_id BLOB    NOT NULL CHECK (length(block_id) = 48),
            height   INTEGER NOT NULL CHECK (height >= 0),
            tx_ord   INTEGER NOT NULL CHECK (tx_ord >= 0),
            tx_kind  INTEGER NOT NULL CHECK (tx_kind IN (0, 1)),
            fee      INTEGER NOT NULL CHECK (fee >= 0),
            burn     INTEGER NOT NULL CHECK (burn >= 0)
        ) WITHOUT ROWID;

        CREATE TABLE IF NOT EXISTS owner_history (
            owner         BLOB    NOT NULL CHECK (length(owner) = 48),
            height        INTEGER NOT NULL CHECK (height >= 0),
            tx_ord        INTEGER NOT NULL CHECK (tx_ord >= 0),
            txid          BLOB    NOT NULL CHECK (length(txid) = 48),
            direction     INTEGER NOT NULL CHECK (direction IN (0, 1)),
            amount_atomic INTEGER NOT NULL CHECK (amount_atomic >= 0),
            PRIMARY KEY (owner, height, tx_ord, txid, direction)
        ) WITHOUT ROWID;

        CREATE TABLE IF NOT EXISTS block_meta (
            block_id         BLOB    PRIMARY KEY CHECK (length(block_id) = 48),
            height           INTEGER NOT NULL CHECK (height >= 0),
            raw_bytes        INTEGER NOT NULL CHECK (raw_bytes >= 0),
            tx_count         INTEGER NOT NULL CHECK (tx_count >= 0),
            total_fees       INTEGER NOT NULL CHECK (total_fees >= 0),
            total_burn       INTEGER NOT NULL CHECK (total_burn >= 0),
            reward_atomic    INTEGER NOT NULL CHECK (reward_atomic >= 0),
            miner_owner      BLOB,
            observed_at_unix INTEGER,
            observed_live    INTEGER NOT NULL DEFAULT 0 CHECK (observed_live IN (0, 1))
        ) WITHOUT ROWID;

        CREATE INDEX IF NOT EXISTS idx_headers_height ON headers(height);
        CREATE INDEX IF NOT EXISTS idx_headers_parent ON headers(parent_id);
        CREATE INDEX IF NOT EXISTS idx_blocks_height ON blocks(height);
        CREATE INDEX IF NOT EXISTS idx_tx_index_height ON tx_index(height);
        CREATE INDEX IF NOT EXISTS idx_owner_history_page ON owner_history(owner, height DESC, tx_ord DESC);
        CREATE INDEX IF NOT EXISTS idx_block_meta_height ON block_meta(height DESC);
        CREATE INDEX IF NOT EXISTS idx_block_meta_live ON block_meta(observed_live, observed_at_unix);"
    ))?;
    Ok(())
}

/// Transactional v1 -> v2 schema migration with `Failpoint::DuringMigration` support (A-12).
pub fn migrate_if_needed(conn: &mut Connection, hook: FailpointHook) -> Result<(), StorageError> {
    let ver: u32 = conn.query_row("SELECT schema_version FROM meta WHERE id = 1", [], |r| {
        r.get(0)
    })?;
    if ver == SCHEMA_VERSION {
        return Ok(());
    }
    if ver != 1 {
        return Err(StorageError::SchemaMismatch {
            expected: SCHEMA_VERSION,
            found: ver,
        });
    }

    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute_batch(
        "ALTER TABLE meta ADD COLUMN storage_revision INTEGER NOT NULL DEFAULT 0 CHECK (storage_revision >= 0);
         ALTER TABLE meta ADD COLUMN db_role TEXT NOT NULL DEFAULT 'pilot_live';
         ALTER TABLE meta ADD COLUMN validation_origin TEXT NOT NULL DEFAULT 'genesis_replay';
         ALTER TABLE headers ADD COLUMN cum_work BLOB NOT NULL DEFAULT X'00000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000' CHECK (length(cum_work) = 64);
         CREATE INDEX IF NOT EXISTS idx_headers_parent ON headers(parent_id);",
    )?;
    hook.check(Failpoint::DuringMigration)?;

    // Backfill exact `cum_work` along `active_chain` starting from genesis = 0.
    let mut active_rows = Vec::new();
    {
        let mut stmt = tx.prepare(
            "SELECT ac.height, ac.block_id, h.target
             FROM active_chain ac
             JOIN headers h ON h.block_id = ac.block_id
             ORDER BY ac.height ASC",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, Vec<u8>>(1)?,
                r.get::<_, Vec<u8>>(2)?,
            ))
        })?;
        for r in rows {
            active_rows.push(r?);
        }
    }
    let mut cum = U512::ZERO;
    for (h, bid, tgt_b) in active_rows {
        if h > 0 {
            if tgt_b.len() != 32 {
                return Err(StorageError::Corruption(
                    "migration header target != 32 B".into(),
                ));
            }
            let mut tb = [0u8; 32];
            tb.copy_from_slice(&tgt_b);
            let bw = Target256(tb)
                .block_work()
                .ok_or_else(|| StorageError::Corruption("migration zero target".into()))?;
            cum = cum
                .checked_add(bw)
                .ok_or_else(|| StorageError::Corruption("migration cum_work overflow".into()))?;
        }
        tx.execute(
            "UPDATE headers SET cum_work = ?1 WHERE block_id = ?2",
            params![cum.to_be_bytes_64().as_slice(), bid.as_slice()],
        )?;
    }

    tx.execute(
        "UPDATE meta SET schema_version = ?1 WHERE id = 1",
        params![SCHEMA_VERSION],
    )?;
    tx.commit()?;
    Ok(())
}

pub fn verify_meta_matches_manifest(
    conn: &Connection,
    manifest: &ChainManifest,
) -> Result<(DbRole, ValidationOrigin), StorageError> {
    type ManifestMetaRow = (u32, String, Vec<u8>, Vec<u8>, i64, Vec<u8>, String, String);
    let row: ManifestMetaRow = conn.query_row(
        "SELECT schema_version, network_name, chain_id, genesis_id, genesis_timestamp, pow_limit,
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
            ))
        },
    )?;
    if row.0 != SCHEMA_VERSION {
        return Err(StorageError::SchemaMismatch {
            expected: SCHEMA_VERSION,
            found: row.0,
        });
    }
    let gen_ts = u64_to_i64(manifest.genesis_timestamp, "genesis_timestamp")?;
    if row.1 != manifest.network_name
        || row.2.as_slice() != manifest.chain_id.0
        || row.3.as_slice() != manifest.genesis_id.0
        || row.4 != gen_ts
        || row.5.as_slice() != manifest.pow_limit.0
    {
        return Err(StorageError::NetworkMismatch);
    }
    Ok((DbRole::parse(&row.6)?, ValidationOrigin::parse(&row.7)?))
}
