//! Branch-aware persistent Header DAG operations.
//! Stores verified headers separately from the active full-block chain.
//! `HeaderVerified` NEVER activates the UTXO ledger!

use std::collections::VecDeque;

use rusqlite::{params, OptionalExtension};
use upow_consensus::{DaaClockState, TipInfo};
use upow_pow::VerifiedHeaderToken;
use upow_primitives::{BlockHeader, Hash384, MTP_WINDOW, U512};

use crate::error::{i64_to_u64, u64_to_i64, StorageError};
use crate::store::{blob_to_64, blob_to_hash384, SqliteChainStore};

pub const HEADER_STATUS_VERIFIED: i64 = 1;
pub const HEADER_STATUS_ACTIVE_VALIDATED: i64 = 2;
pub const HEADER_STATUS_INVALID_CONSENSUS: i64 = 3;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredHeaderInfo {
    pub block_id: Hash384,
    pub header: BlockHeader,
    pub per_block_work: U512,
    pub cum_work: U512,
    pub daa_clock: DaaClockState,
    pub status: i64,
}

impl SqliteChainStore {
    /// Persists a `HeaderVerified` entry produced strictly from an opaque `VerifiedHeaderToken`.
    pub fn insert_verified_header(
        &self,
        token: &VerifiedHeaderToken,
        cum_work: U512,
        daa_clock: DaaClockState,
    ) -> Result<(), StorageError> {
        self.ensure_writable()?;
        let hdr = token.header();
        let bid = token.block_id();
        let bw = hdr
            .target
            .block_work()
            .ok_or(StorageError::HeaderVerificationFailed("zero target".into()))?;
        self.conn.execute(
            "INSERT OR IGNORE INTO headers
             (block_id, parent_id, height, timestamp, raw_hdr, target, work, cum_work, daa_elapsed, daa_mtp, status)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                bid.0.as_slice(),
                hdr.parent_id.0.as_slice(),
                u64_to_i64(hdr.height, "header.height")?,
                u64_to_i64(hdr.timestamp, "header.timestamp")?,
                token.header_bytes().as_slice(),
                hdr.target.0.as_slice(),
                bw.to_be_bytes_64().as_slice(),
                cum_work.to_be_bytes_64().as_slice(),
                u64_to_i64(daa_clock.elapsed_secs, "header.daa_elapsed")?,
                u64_to_i64(daa_clock.mtp_secs, "header.daa_mtp")?,
                HEADER_STATUS_VERIFIED,
            ],
        )?;
        Ok(())
    }

    pub fn mark_header_invalid_consensus(&self, bid: &Hash384) -> Result<(), StorageError> {
        self.ensure_writable()?;
        self.conn.execute(
            "UPDATE headers SET status = ?1 WHERE block_id = ?2 AND status != ?3",
            params![
                HEADER_STATUS_INVALID_CONSENSUS,
                bid.0.as_slice(),
                HEADER_STATUS_ACTIVE_VALIDATED
            ],
        )?;
        Ok(())
    }

    /// Reads and cryptographically checks a header row against its key & stored metadata (A-07).
    pub fn get_header_info(&self, bid: &Hash384) -> Result<Option<StoredHeaderInfo>, StorageError> {
        type Row = (Vec<u8>, i64, i64, Vec<u8>, Vec<u8>, Vec<u8>, Vec<u8>, i64, i64, i64);
        let row: Option<Row> = self
            .conn
            .query_row(
                "SELECT parent_id, height, timestamp, raw_hdr, target, work, cum_work, daa_elapsed, daa_mtp, status
                 FROM headers WHERE block_id = ?1",
                params![bid.0.as_slice()],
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
                    ))
                },
            )
            .optional()?;
        let Some((pid_b, h_i, ts_i, raw, tgt_b, work_b, cum_b, daa_e_i, daa_m_i, status)) = row else {
            return Ok(None);
        };
        let hdr = BlockHeader::decode(&raw)
            .map_err(|e| StorageError::HeaderVerificationFailed(e.to_string()))?;
        let computed_id = upow_crypto::block_id(&raw);
        let pid = blob_to_hash384(&pid_b, "headers.parent_id")?;
        let h = i64_to_u64(h_i, "headers.height")?;
        let ts = i64_to_u64(ts_i, "headers.timestamp")?;
        if computed_id != *bid
            || hdr.parent_id != pid
            || hdr.height != h
            || hdr.timestamp != ts
            || hdr.target.0.as_slice() != tgt_b.as_slice()
        {
            return Err(StorageError::HeaderVerificationFailed(
                "stored header metadata mismatches canonical raw_hdr".into(),
            ));
        }
        Ok(Some(StoredHeaderInfo {
            block_id: *bid,
            header: hdr,
            per_block_work: U512::from_be_bytes_64(&blob_to_64(&work_b, "headers.work")?),
            cum_work: U512::from_be_bytes_64(&blob_to_64(&cum_b, "headers.cum_work")?),
            daa_clock: DaaClockState {
                elapsed_secs: i64_to_u64(daa_e_i, "headers.daa_elapsed")?,
                mtp_secs: i64_to_u64(daa_m_i, "headers.daa_mtp")?,
            },
            status,
        }))
    }

    /// Walks up `parent_id` links along a specific branch to compute its last `<= 11` timestamps (B3).
    pub fn header_branch_mtp_timestamps(
        &self,
        parent_id: &Hash384,
    ) -> Result<Vec<u64>, StorageError> {
        let mut ts = Vec::with_capacity(MTP_WINDOW);
        let mut cur = *parent_id;
        for _ in 0..MTP_WINDOW {
            let info = self
                .get_header_info(&cur)?
                .ok_or(StorageError::NotFound("branch_parent_header"))?;
            ts.push(info.header.timestamp);
            if info.header.height == 0 {
                break;
            }
            cur = info.header.parent_id;
        }
        ts.reverse();
        Ok(ts)
    }

    /// Walks up `parent_id` links collecting up to 11 **mined** timestamps (excluding genesis height 0).
    pub fn header_branch_mined_timestamps(
        &self,
        parent_id: &Hash384,
    ) -> Result<Vec<u64>, StorageError> {
        let mut ts = Vec::with_capacity(MTP_WINDOW);
        let mut cur = *parent_id;
        for _ in 0..MTP_WINDOW {
            let info = self
                .get_header_info(&cur)?
                .ok_or(StorageError::NotFound("branch_parent_header"))?;
            if info.header.height == 0 {
                break;
            }
            ts.push(info.header.timestamp);
            cur = info.header.parent_id;
        }
        ts.reverse();
        Ok(ts)
    }

    /// Clears `INVALID_CONSENSUS` flags on headers whose retained body (if present) passes
    /// commitment checks and whose header linkage/PoW/target are valid (K01 offline recovery).
    pub fn repair_invalid_headers(
        &mut self,
        scratch: &mut upow_pow::ConsensusPowScratch,
    ) -> Result<(u64, u64), StorageError> {
        self.ensure_writable()?;
        let ids: Vec<Vec<u8>> = {
            let mut stmt = self.conn.prepare(
                "SELECT block_id FROM headers WHERE status = ?1 ORDER BY height ASC",
            )?;
            let rows = stmt.query_map(params![HEADER_STATUS_INVALID_CONSENSUS], |r| r.get(0))?;
            let mut out = Vec::new();
            for r in rows {
                out.push(r?);
            }
            out
        };
        let mut repaired = 0u64;
        let mut kept_invalid = 0u64;
        for id_b in ids {
            let bid = blob_to_hash384(&id_b, "headers.block_id")?;
            let Some(info) = self.get_header_info(&bid)? else {
                kept_invalid += 1;
                continue;
            };
            let parent_ok = if info.header.height == 0 {
                bid == self.manifest.genesis_id
            } else if let Some(parent) = self.get_header_info(&info.header.parent_id)? {
                let ptip = TipInfo {
                    block_id: parent.block_id,
                    height: parent.header.height,
                    timestamp: parent.header.timestamp,
                    work: parent.cum_work,
                    daa_clock: parent.daa_clock,
                };
                let exp_target = self
                    .manifest
                    .expected_next_target(info.header.height, &ptip);
                info.header.target == exp_target
                    && upow_pow::verify_consensus_header_pow(
                        &info.header,
                        &exp_target,
                        &self.manifest.pow_limit,
                        &self.manifest.chain_id,
                        scratch,
                    )
                    .is_ok()
            } else {
                false
            };
            if parent_ok {
                if let Some(raw_blk) = self.get_block_bytes(&bid)? {
                    if let Ok(blk) = upow_primitives::Block::decode(&raw_blk) {
                        if crate::spool::check_body(&blk, &bid).is_err() {
                            self.conn.execute(
                                "DELETE FROM blocks WHERE block_id = ?1",
                                params![bid.0.as_slice()],
                            )?;
                        }
                    } else {
                        self.conn.execute(
                            "DELETE FROM blocks WHERE block_id = ?1",
                            params![bid.0.as_slice()],
                        )?;
                    }
                }
                self.conn.execute(
                    "UPDATE headers SET status = ?1 WHERE block_id = ?2",
                    params![HEADER_STATUS_VERIFIED, bid.0.as_slice()],
                )?;
                repaired += 1;
            } else {
                kept_invalid += 1;
            }
        }
        Ok((repaired, kept_invalid))
    }

    /// Returns best eligible verified header tip (excluding `InvalidConsensus`), ordered by
    /// `cum_work DESC, block_id ASC`.
    pub fn best_verified_header_tip(&self) -> Result<Option<TipInfo>, StorageError> {
        type Row = (Vec<u8>, i64, i64, Vec<u8>, i64, i64);
        let row: Option<Row> = self
            .conn
            .query_row(
                "SELECT block_id, height, timestamp, cum_work, daa_elapsed, daa_mtp
                 FROM headers
                 WHERE status IN (1, 2)
                 ORDER BY cum_work DESC, block_id ASC
                 LIMIT 1",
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
            )
            .optional()?;
        match row {
            None => Ok(None),
            Some((bid_b, h_i, ts_i, cw_b, de_i, dm_i)) => Ok(Some(TipInfo {
                block_id: blob_to_hash384(&bid_b, "headers.block_id")?,
                height: i64_to_u64(h_i, "headers.height")?,
                timestamp: i64_to_u64(ts_i, "headers.timestamp")?,
                work: U512::from_be_bytes_64(&blob_to_64(&cw_b, "headers.cum_work")?),
                daa_clock: DaaClockState {
                    elapsed_secs: i64_to_u64(de_i, "headers.daa_elapsed")?,
                    mtp_secs: i64_to_u64(dm_i, "headers.daa_mtp")?,
                },
            })),
        }
    }

    /// Builds an exponentially stepped block locator (`<= 64` BlockIDs, always ending at genesis).
    pub fn build_block_locator(&self, max_ids: usize) -> Result<Vec<Hash384>, StorageError> {
        let cap = max_ids.clamp(1, 64);
        let mut out = Vec::with_capacity(cap);
        let mut height = self.tip.height;
        let mut step = 1u64;
        while out.len() < cap {
            if let Some(bid) = self.get_active_block_id_at(height)? {
                if out.last().copied() != Some(bid) {
                    out.push(bid);
                }
            }
            if height == 0 {
                break;
            }
            if out.len() >= 10 {
                step = step.saturating_mul(2);
            }
            height = height.saturating_sub(step);
        }
        if out.last().copied() != Some(self.manifest.genesis_id) {
            if out.len() == cap {
                out.pop();
            }
            out.push(self.manifest.genesis_id);
        }
        Ok(out)
    }

    /// Walks back from `tip_id` along `headers` until intersecting `active_chain`, returning
    /// `(common_ancestor_height, branch_ids_oldest_to_newest)`.
    pub fn find_branch_from_active(
        &self,
        tip_id: &Hash384,
        max_depth: usize,
    ) -> Result<(u64, Vec<Hash384>), StorageError> {
        let mut branch = Vec::new();
        let mut cur = *tip_id;
        for _ in 0..=max_depth {
            let info = self
                .get_header_info(&cur)?
                .ok_or(StorageError::NotFound("header_ancestor"))?;
            if let Some(active_id) = self.get_active_block_id_at(info.header.height)? {
                if active_id == cur {
                    branch.reverse();
                    return Ok((info.header.height, branch));
                }
            }
            if info.header.height == 0 {
                return Err(StorageError::HeaderVerificationFailed(
                    "branch does not connect to genesis".into(),
                ));
            }
            branch.push(cur);
            cur = info.header.parent_id;
        }
        Err(StorageError::HeaderVerificationFailed(
            "branch exceeds max_depth".into(),
        ))
    }

    /// Finds the fork point and retains only the oldest `capacity` candidate IDs.
    /// The header walk and the block body download window have different bounds.
    pub fn find_branch_prefix_from_active(
        &self,
        tip: &Hash384,
        capacity: usize,
    ) -> Result<(u64, Vec<Hash384>), StorageError> {
        let mut stmt = self.conn.prepare_cached(
            "WITH RECURSIVE path(id, parent, height, common) AS (
                SELECT h.block_id, h.parent_id, h.height, a.block_id IS NOT NULL
                FROM headers h LEFT JOIN active_chain a ON a.height=h.height AND a.block_id=h.block_id
                WHERE h.block_id=?1 AND h.status IN (1,2)
                UNION ALL
                SELECT h.block_id, h.parent_id, h.height, a.block_id IS NOT NULL
                FROM path p JOIN headers h ON h.block_id=p.parent AND h.height=p.height-1
                LEFT JOIN active_chain a ON a.height=h.height AND a.block_id=h.block_id
                WHERE NOT p.common AND h.status IN (1,2)
             ) SELECT id, height, common FROM path",
        )?;
        let mut rows = stmt.query(params![&tip.0[..]])?;
        let mut prefix = VecDeque::new();
        let capacity = capacity.max(1);
        while let Some(row) = rows.next()? {
            if row.get::<_, bool>(2)? {
                return Ok((
                    i64_to_u64(row.get(1)?, "common_height")?,
                    prefix.into_iter().rev().collect(),
                ));
            }
            if prefix.len() == capacity {
                prefix.pop_front();
            }
            let id: Vec<u8> = row.get(0)?;
            prefix.push_back(blob_to_hash384(&id, "candidate_block_id")?);
        }
        Err(StorageError::HeaderVerificationFailed(
            "candidate branch does not connect to the active chain".into(),
        ))
    }
}
