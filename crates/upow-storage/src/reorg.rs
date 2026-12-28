//! Atomic SQLite disk reorg (Phase 8.4A / A-05, A-06, A-07, A-08):
//! - `reorg_from_spool` streams ONE block at a time from bounded disk `BlockSpool` (no 4 GiB RAM vec!).
//! - Uses bounded `load_undo_bounded`, fallible `TxReadView`, fresh DB `owner_index_enabled`,
//!   and poisons the handle if a post-commit error occurs.

use rusqlite::{params, OptionalExtension, Transaction, TransactionBehavior};
use upow_consensus::{
    expected_next_target, is_better_tip, plan_block_transition, validate_undo_preconditions,
    ChainManifest, ChainReadView, ConsensusError, TipInfo, UtxoRecord,
};
use upow_pow::{verify_consensus_header_pow, ConsensusPowScratch};
use upow_primitives::{Block, Hash384, OutPoint, MTP_WINDOW};

use crate::error::{i64_to_u64, u64_to_i64, StorageError};
use crate::failpoint::Failpoint;
use crate::spool::BlockSpool;
use crate::store::{
    apply_delta_in_tx, apply_undo_in_tx, blob_to_hash384, load_undo_bounded, SqliteChainStore,
};

fn read_branch_block(
    db: &rusqlite::Connection,
    spool: &BlockSpool,
    id: &Hash384,
) -> Result<Block, StorageError> {
    if spool.contains(id) {
        return spool.read_block(id);
    }
    let raw: Vec<u8> = db
        .query_row(
            "SELECT raw_block FROM blocks WHERE block_id=?1 AND pruned=0 AND raw_block IS NOT NULL",
            params![&id.0[..]],
            |row| row.get(0),
        )
        .optional()?
        .ok_or(StorageError::NotFound("branch_block_body"))?;
    let block = Block::decode(&raw)?;
    if upow_crypto::block_id(&block.header.encode()) != *id {
        return Err(StorageError::Corruption(
            "retained branch block ID mismatch".into(),
        ));
    }
    Ok(block)
}

struct TxReadView<'a> {
    tx: &'a Transaction<'a>,
    manifest: &'a ChainManifest,
    tip: TipInfo,
    total_minted: u64,
    total_burned: u64,
}

impl<'a> ChainReadView for TxReadView<'a> {
    fn manifest(&self) -> &ChainManifest {
        self.manifest
    }
    fn tip(&self) -> &TipInfo {
        &self.tip
    }
    fn recent_timestamps(&self) -> Result<Vec<u64>, ConsensusError> {
        let tip_h = u64_to_i64(self.tip.height, "tip.height")
            .map_err(|e| ConsensusError::StateRead(e.to_string()))?;
        let mut stmt = self
            .tx
            .prepare_cached(
                "SELECT h.timestamp
                 FROM active_chain ac
                 JOIN headers h ON h.block_id = ac.block_id
                 WHERE ac.height <= ?1
                 ORDER BY ac.height DESC
                 LIMIT ?2",
            )
            .map_err(|e| ConsensusError::StateRead(e.to_string()))?;
        let rows = stmt
            .query_map(params![tip_h, MTP_WINDOW as i64], |r| r.get::<_, i64>(0))
            .map_err(|e| ConsensusError::StateRead(e.to_string()))?;
        let mut ts = Vec::with_capacity(MTP_WINDOW);
        for row in rows {
            let v = row.map_err(|e| ConsensusError::StateRead(e.to_string()))?;
            ts.push(
                i64_to_u64(v, "header.timestamp")
                    .map_err(|e| ConsensusError::StateRead(e.to_string()))?,
            );
        }
        ts.reverse();
        Ok(ts)
    }
    fn total_minted(&self) -> u64 {
        self.total_minted
    }
    fn total_burned(&self) -> u64 {
        self.total_burned
    }
    fn get_utxo(&self, op: &OutPoint) -> Result<Option<UtxoRecord>, ConsensusError> {
        let key = op.to_db_key();
        let row: Option<(i64, Vec<u8>, i64, i64)> = self
            .tx
            .query_row(
                "SELECT amount, owner, created_height, is_coinbase FROM utxo WHERE outpoint = ?1",
                params![key.as_slice()],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()
            .map_err(|e| ConsensusError::StateRead(e.to_string()))?;
        match row {
            None => Ok(None),
            Some((amt, own, ch, cb)) => Ok(Some(UtxoRecord {
                amount: i64_to_u64(amt, "utxo.amount")
                    .map_err(|e| ConsensusError::StateRead(e.to_string()))?,
                owner: blob_to_hash384(&own, "utxo.owner")
                    .map_err(|e| ConsensusError::StateRead(e.to_string()))?,
                created_height: i64_to_u64(ch, "utxo.created_height")
                    .map_err(|e| ConsensusError::StateRead(e.to_string()))?,
                is_coinbase: cb != 0,
            })),
        }
    }
}

impl SqliteChainStore {
    /// Streaming atomic reorg reading ONE block at a time from bounded disk `BlockSpool` (`A-08`).
    pub fn reorg_from_spool(
        &mut self,
        common_ancestor_height: u64,
        branch_ids: &[Hash384],
        spool: &BlockSpool,
        scratch: &mut ConsensusPowScratch,
    ) -> Result<TipInfo, StorageError> {
        self.ensure_writable()?;
        if branch_ids.is_empty() {
            return Err(ConsensusError::EmptyReorgBranch.into());
        }
        if common_ancestor_height > self.tip.height {
            return Err(ConsensusError::HeightMismatch {
                expected: self.tip.height,
                got: common_ancestor_height,
            }
            .into());
        }
        if common_ancestor_height < self.pruned_below_height {
            return Err(StorageError::UndoPruned {
                required_height: common_ancestor_height + 1,
                pruned_below: self.pruned_below_height,
            });
        }

        let anc_id = self
            .get_active_block_id_at(common_ancestor_height)?
            .ok_or(StorageError::NotFound("common_ancestor"))?;
        let anc_info = self
            .get_header_info(&anc_id)?
            .ok_or(StorageError::NotFound("common_ancestor_header"))?;
        let orig_tip = self.tip.clone();
        let hook = self.failpoint;
        let manifest = self.manifest.clone();

        // Quick header-only work precheck before touching SQLite write transaction
        let mut parent_id = anc_id;
        let mut parent_h = common_ancestor_height;
        let mut parent_ts = anc_info.header.timestamp;
        let mut added_work = upow_primitives::U512::ZERO;
        let mut last_ts = parent_ts;
        let mut last_h = parent_h;
        for bid in branch_ids {
            let blk = read_branch_block(&self.conn, spool, bid)?;
            let exp_h = parent_h
                .checked_add(1)
                .ok_or(ConsensusError::AmountOverflow)?;
            if blk.header.parent_id != parent_id || blk.header.height != exp_h {
                return Err(ConsensusError::ParentMismatch.into());
            }
            let exp_target = expected_next_target(
                exp_h,
                parent_h,
                parent_ts,
                manifest.genesis_timestamp,
                manifest.pow_limit,
            );
            if blk.header.target != exp_target || !exp_target.is_valid_within(&manifest.pow_limit) {
                return Err(ConsensusError::TargetMismatch.into());
            }
            let bw = exp_target
                .block_work()
                .ok_or(ConsensusError::TargetMismatch)?;
            added_work = added_work
                .checked_add(bw)
                .ok_or(ConsensusError::AmountOverflow)?;
            parent_id = *bid;
            parent_h = exp_h;
            parent_ts = blk.header.timestamp;
            last_ts = parent_ts;
            last_h = exp_h;
        }
        let cand_tip_pre = TipInfo {
            block_id: *branch_ids.last().unwrap(),
            height: last_h,
            timestamp: last_ts,
            work: anc_info
                .cum_work
                .checked_add(added_work)
                .ok_or(ConsensusError::AmountOverflow)?,
        };
        if !is_better_tip(&cand_tip_pre, &orig_tip) {
            return Err(ConsensusError::ForkChoiceRejected.into());
        }

        // Now stream unwind + forward PoW/body apply ONE block at a time inside ONE transaction.
        let mut cur_ver = self.state_version;
        let mut cur_tip = self.tip.clone();
        let mut cur_minted = self.total_minted;
        let mut cur_burned = self.total_burned;
        let mut owner_idx = self.owner_index_enabled;

        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        hook.check(Failpoint::AfterBegin)?;

        while cur_tip.height > common_ancestor_height {
            let undo = load_undo_bounded(&tx, &cur_tip.block_id)?;
            let view = TxReadView {
                tx: &tx,
                manifest: &manifest,
                tip: cur_tip.clone(),
                total_minted: cur_minted,
                total_burned: cur_burned,
            };
            validate_undo_preconditions(&view, &undo)?;
            owner_idx = apply_undo_in_tx(&tx, &undo, cur_ver, hook)?;
            cur_tip = undo.prev_tip().clone();
            cur_minted = undo.prev_minted();
            cur_burned = undo.prev_burned();
            cur_ver = cur_ver
                .checked_add(1)
                .ok_or(StorageError::IntegerRange("state_version"))?;
        }

        for bid in branch_ids {
            let blk = read_branch_block(&tx, spool, bid)?;
            let exp_target = expected_next_target(
                blk.header.height,
                cur_tip.height,
                cur_tip.timestamp,
                manifest.genesis_timestamp,
                manifest.pow_limit,
            );
            let tok = verify_consensus_header_pow(
                &blk.header,
                &exp_target,
                &manifest.pow_limit,
                &manifest.chain_id,
                scratch,
            )?;
            let delta = {
                let view = TxReadView {
                    tx: &tx,
                    manifest: &manifest,
                    tip: cur_tip.clone(),
                    total_minted: cur_minted,
                    total_burned: cur_burned,
                };
                plan_block_transition(&view, &blk, &tok)?
            };
            owner_idx = apply_delta_in_tx(&tx, &delta, cur_ver, hook)?;
            cur_tip = delta.new_tip;
            cur_minted = delta.new_minted;
            cur_burned = delta.new_burned;
            cur_ver = cur_ver
                .checked_add(1)
                .ok_or(StorageError::IntegerRange("state_version"))?;
        }

        if !is_better_tip(&cur_tip, &orig_tip) {
            return Err(ConsensusError::ForkChoiceRejected.into());
        }

        hook.check(Failpoint::BeforeCommit)?;
        tx.commit()?;

        if let Err(e) = hook.check(Failpoint::AfterCommitBeforePublish) {
            self.poisoned = true;
            return Err(StorageError::CommittedReloadRequired(e.to_string()));
        }

        self.tip = cur_tip.clone();
        self.total_minted = cur_minted;
        self.total_burned = cur_burned;
        self.state_version = cur_ver;
        self.owner_index_enabled = owner_idx;
        Ok(cur_tip)
    }

    /// Convenience wrapper spooling a small in-memory slice through `BlockSpool` then calling
    /// `reorg_from_spool`.
    pub fn reorg_to_branch(
        &mut self,
        common_ancestor_height: u64,
        new_branch: &[Block],
        scratch: &mut ConsensusPowScratch,
    ) -> Result<TipInfo, StorageError> {
        let tmp_spool_dir = tempfile::Builder::new()
            .prefix("upow-reorg-spool-")
            .tempdir_in(
                self.db_path
                    .parent()
                    .unwrap_or_else(|| std::path::Path::new(".")),
            )?;
        let spool = BlockSpool::open(
            tmp_spool_dir.path(),
            crate::StorageProfile::Balanced2GiB.default_spool_bytes(),
        )?;
        let mut ids = Vec::with_capacity(new_branch.len());
        for blk in new_branch {
            let raw = blk.encode()?;
            let bid = upow_crypto::block_id(&blk.header.encode());
            spool.put_raw(&bid, &raw)?;
            ids.push(bid);
        }
        self.reorg_from_spool(common_ancestor_height, &ids, &spool, scratch)
    }

    #[cfg(feature = "test-harness")]
    pub fn reorg_for_sim_harness_only(
        &mut self,
        common_ancestor_height: u64,
        new_branch: &[Block],
    ) -> Result<TipInfo, StorageError> {
        self.ensure_writable()?;
        upow_consensus::sim_harness::ensure_not_devnet(self.manifest.chain_id)?;
        if new_branch.is_empty() {
            return Err(ConsensusError::EmptyReorgBranch.into());
        }
        if common_ancestor_height > self.tip.height {
            return Err(ConsensusError::HeightMismatch {
                expected: self.tip.height,
                got: common_ancestor_height,
            }
            .into());
        }
        if common_ancestor_height < self.pruned_below_height {
            return Err(StorageError::UndoPruned {
                required_height: common_ancestor_height + 1,
                pruned_below: self.pruned_below_height,
            });
        }
        let orig_tip = self.tip.clone();
        let hook = self.failpoint;
        let mut cur_ver = self.state_version;
        let mut cur_tip = self.tip.clone();
        let mut cur_minted = self.total_minted;
        let mut cur_burned = self.total_burned;
        let mut owner_idx = self.owner_index_enabled;
        let manifest = self.manifest.clone();

        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        while cur_tip.height > common_ancestor_height {
            let undo = load_undo_bounded(&tx, &cur_tip.block_id)?;
            let view = TxReadView {
                tx: &tx,
                manifest: &manifest,
                tip: cur_tip.clone(),
                total_minted: cur_minted,
                total_burned: cur_burned,
            };
            validate_undo_preconditions(&view, &undo)?;
            owner_idx = apply_undo_in_tx(&tx, &undo, cur_ver, hook)?;
            cur_tip = undo.prev_tip().clone();
            cur_minted = undo.prev_minted();
            cur_burned = undo.prev_burned();
            cur_ver = cur_ver
                .checked_add(1)
                .ok_or(StorageError::IntegerRange("state_version"))?;
        }

        for blk in new_branch {
            let delta = {
                let view = TxReadView {
                    tx: &tx,
                    manifest: &manifest,
                    tip: cur_tip.clone(),
                    total_minted: cur_minted,
                    total_burned: cur_burned,
                };
                upow_consensus::sim_harness::plan_sim_block(&view, blk)?
            };
            owner_idx = apply_delta_in_tx(&tx, &delta, cur_ver, hook)?;
            cur_tip = delta.new_tip;
            cur_minted = delta.new_minted;
            cur_burned = delta.new_burned;
            cur_ver = cur_ver
                .checked_add(1)
                .ok_or(StorageError::IntegerRange("state_version"))?;
        }
        if !is_better_tip(&cur_tip, &orig_tip) {
            return Err(ConsensusError::ForkChoiceRejected.into());
        }
        tx.commit()?;
        self.tip = cur_tip.clone();
        self.total_minted = cur_minted;
        self.total_burned = cur_burned;
        self.state_version = cur_ver;
        self.owner_index_enabled = owner_idx;
        Ok(cur_tip)
    }
}
