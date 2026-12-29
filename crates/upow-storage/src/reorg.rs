//! Atomic SQLite disk reorg:
//! - `reorg_from_spool` streams ONE block at a time from bounded disk `BlockSpool` (no 4 GiB RAM vec!).
//! - Uses bounded `load_undo_bounded`, fallible `TxReadView`, fresh DB `owner_index_enabled`,
//!   and poisons the handle if a post-commit error occurs.

use rusqlite::{params, OptionalExtension, Transaction, TransactionBehavior};
use upow_consensus::{
    is_better_tip, plan_block_transition, validate_undo_preconditions, ChainManifest,
    ChainReadView, ConsensusError, DaaClockState, TipInfo, UtxoRecord,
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
    crate::spool::check_body(&block, id)?;
    Ok(block)
}

struct TxReadView<'a> {
    tx: &'a Transaction<'a>,
    manifest: &'a ChainManifest,
    tip: TipInfo,
    total_minted: u128,
    total_burned: u128,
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
    fn total_minted(&self) -> u128 {
        self.total_minted
    }
    fn total_burned(&self) -> u128 {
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
        let mut parent_tip = TipInfo {
            block_id: anc_id,
            height: common_ancestor_height,
            timestamp: anc_info.header.timestamp,
            work: anc_info.cum_work,
            daa_clock: anc_info.daa_clock,
        };
        let mut recent_mined = self.header_branch_mined_timestamps(&anc_id)?;
        let mut added_work = upow_primitives::U512::ZERO;
        let mut last_ts = parent_tip.timestamp;
        let mut last_h = parent_tip.height;
        let mut last_clock = parent_tip.daa_clock;
        for bid in branch_ids {
            let blk = read_branch_block(&self.conn, spool, bid)?;
            let exp_h = parent_tip
                .height
                .checked_add(1)
                .ok_or(ConsensusError::AmountOverflow)?;
            if blk.header.parent_id != parent_tip.block_id || blk.header.height != exp_h {
                return Err(ConsensusError::ParentMismatch.into());
            }
            let exp_target = manifest.expected_next_target(exp_h, &parent_tip);
            if blk.header.target != exp_target || !exp_target.is_valid_within(&manifest.pow_limit) {
                return Err(ConsensusError::TargetMismatch.into());
            }
            let bw = exp_target
                .block_work()
                .ok_or(ConsensusError::TargetMismatch)?;
            added_work = added_work
                .checked_add(bw)
                .ok_or(ConsensusError::AmountOverflow)?;
            recent_mined.push(blk.header.timestamp);
            if recent_mined.len() > MTP_WINDOW {
                let drop_n = recent_mined.len() - MTP_WINDOW;
                recent_mined.drain(0..drop_n);
            }
            let next_clock = if manifest.uses_daa03 {
                upow_consensus::advance_daa_clock(
                    exp_h,
                    parent_tip.daa_clock,
                    &recent_mined,
                    manifest.daa_max_mtp_step_secs,
                )?
            } else {
                DaaClockState::GENESIS
            };
            parent_tip = TipInfo {
                block_id: *bid,
                height: exp_h,
                timestamp: blk.header.timestamp,
                work: parent_tip
                    .work
                    .checked_add(bw)
                    .ok_or(ConsensusError::AmountOverflow)?,
                daa_clock: next_clock,
            };
            last_ts = blk.header.timestamp;
            last_h = exp_h;
            last_clock = next_clock;
        }
        let cand_tip_pre = TipInfo {
            block_id: *branch_ids.last().unwrap(),
            height: last_h,
            timestamp: last_ts,
            work: anc_info
                .cum_work
                .checked_add(added_work)
                .ok_or(ConsensusError::AmountOverflow)?,
            daa_clock: last_clock,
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
            let exp_target = manifest.expected_next_target(blk.header.height, &cur_tip);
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
            owner_idx = apply_delta_in_tx(&tx, &delta, Some(&blk), None, false, cur_ver, hook)?;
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


}
