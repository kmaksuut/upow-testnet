//! History pruning policy:
//! - Enforces `keep_recent >= MIN_PRUNE_HORIZON (512)`.
//! - Reads active height & `pruned_below_height` fresh INSIDE `BEGIN IMMEDIATE` and increments
//!   `storage_revision` atomically so concurrent stale handles cannot race.

use rusqlite::{params, TransactionBehavior};

use crate::error::{i64_to_u64, u64_to_i64, StorageError};
use crate::schema::MIN_PRUNE_HORIZON;
use crate::store::SqliteChainStore;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PruneStats {
    pub pruned_below_height: u64,
    pub blocks_pruned: u64,
    pub undos_deleted: u64,
    pub storage_revision: u64,
}

impl SqliteChainStore {
    pub fn prune_history(&mut self, keep_recent: u64) -> Result<PruneStats, StorageError> {
        self.ensure_writable()?;
        if keep_recent < MIN_PRUNE_HORIZON {
            return Err(StorageError::InvalidPruneHorizon {
                requested: keep_recent,
                minimum: MIN_PRUNE_HORIZON,
            });
        }

        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (db_height_i, db_pruned_i, db_rev_i): (i64, i64, i64) = tx.query_row(
            "SELECT active_height, pruned_below_height, storage_revision FROM meta WHERE id = 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        let db_height = i64_to_u64(db_height_i, "active_height")?;
        let db_pruned = i64_to_u64(db_pruned_i, "pruned_below_height")?;
        let db_rev = i64_to_u64(db_rev_i, "storage_revision")?;

        let cutoff = db_height.saturating_sub(keep_recent);
        if cutoff <= db_pruned {
            return Ok(PruneStats {
                pruned_below_height: db_pruned,
                blocks_pruned: 0,
                undos_deleted: 0,
                storage_revision: db_rev,
            });
        }

        let cutoff_i64 = u64_to_i64(cutoff, "prune_cutoff")?;
        let blocks_pruned = tx.execute(
            "UPDATE blocks SET raw_block = NULL, pruned = 1
             WHERE height >= 1 AND height <= ?1 AND pruned = 0",
            params![cutoff_i64],
        )? as u64;
        tx.execute(
            "DELETE FROM undo_ops WHERE block_id IN (SELECT block_id FROM undo_blocks WHERE height <= ?1)",
            params![cutoff_i64],
        )?;
        let undos_deleted = tx.execute(
            "DELETE FROM undo_blocks WHERE height <= ?1",
            params![cutoff_i64],
        )? as u64;
        let next_rev = db_rev
            .checked_add(1)
            .ok_or(StorageError::IntegerRange("storage_revision"))?;
        let changed = tx.execute(
            "UPDATE meta SET pruned_below_height = ?1, storage_revision = ?2
             WHERE id = 1 AND storage_revision = ?3",
            params![
                cutoff_i64,
                u64_to_i64(next_rev, "storage_revision")?,
                db_rev_i
            ],
        )?;
        if changed != 1 {
            return Err(StorageError::StaleState);
        }
        tx.commit()?;
        let _ = self.conn.execute_batch("PRAGMA wal_checkpoint(PASSIVE);");
        self.pruned_below_height = cutoff;
        self.storage_revision = next_rev;
        Ok(PruneStats {
            pruned_below_height: cutoff,
            blocks_pruned,
            undos_deleted,
            storage_revision: next_rev,
        })
    }
}
