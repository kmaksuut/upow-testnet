//! Durable, atomic transaction reservation journal keyed by `(chain_id, account_id, txid, vout)`.
//!
//! Guarantees:
//! - One approval key yields at most one submission (double-click protection).
//! - "Send again" creates a fresh approval key and refreshes eligible inputs.
//! - Never auto-rebroadcasts on timeout or releases `UncertainBroadcast` solely due to elapsed time.
//! - Clearly abandoned unsigned `Draft` entries may release their reservations.

use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::path::Path;

use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;
use thiserror::Error;
use upow_primitives::{Hash384, OutPoint};

pub const JOURNAL_SCHEMA_VERSION: u32 = 1;
pub const UNCONFIRMED_CHANGE_BLOCKER_MSG: &str =
    "Your previous payment's change is awaiting confirmation. Try again after confirmation.";

#[derive(Debug, Error)]
pub enum JournalError {
    #[error("journal I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("journal JSON error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("duplicate approval key '{0}' is already in flight or recorded")]
    DuplicateApproval(String),
    #[error("journal entry not found")]
    NotFound,
    #[error("cannot release reservation in state '{0:?}' without explicit reconciliation")]
    UnsafeRelease(JournalTxState),
    #[error("input outpoint {0} is already reserved by another active transaction")]
    OutpointReserved(String),
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum JournalTxState {
    Draft,
    Signed,
    UncertainBroadcast,
    Accepted,
    Confirmed,
    Rejected,
    Dropped,
    Detached,
    ReturnedToMempool,
}

impl JournalTxState {
    pub fn holds_reservation(self) -> bool {
        matches!(
            self,
            Self::Draft
                | Self::Signed
                | Self::UncertainBroadcast
                | Self::Accepted
                | Self::ReturnedToMempool
        )
    }

    pub fn is_terminal_released(self) -> bool {
        matches!(self, Self::Confirmed | Self::Rejected | Self::Dropped | Self::Detached)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReservedOutpoint {
    pub chain_id_hex: String,
    pub account_id: String,
    pub txid_hex: String,
    pub output_index: u32,
}

impl ReservedOutpoint {
    pub fn canonical_key(&self) -> String {
        format!(
            "{}:{}:{}:{}",
            self.chain_id_hex.to_ascii_lowercase(),
            self.account_id,
            self.txid_hex.to_ascii_lowercase(),
            self.output_index
        )
    }

    pub fn short_outpoint(&self) -> String {
        format!("{}:{}", self.txid_hex.to_ascii_lowercase(), self.output_index)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct JournalEntry {
    pub approval_key: String,
    pub chain_id_hex: String,
    pub account_id: String,
    pub intent: String, // "send" | "multi_send" | "burn"
    pub state: JournalTxState,
    pub txid_hex: Option<String>,
    pub reserved_inputs: Vec<ReservedOutpoint>,
    pub change_outpoint: Option<String>,
    pub recipient_summary: String,
    pub amount_atomic: String,
    pub fee_atomic: String,
    pub burn_atomic: String,
    pub created_unix: u64,
    pub updated_unix: u64,
    pub block_id_hex: Option<String>,
    pub block_height: Option<u64>,
    pub note: Option<String>,
    pub last_error: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TxJournal {
    pub schema_version: u32,
    pub entries: Vec<JournalEntry>,
}

impl Default for TxJournal {
    fn default() -> Self {
        Self {
            schema_version: JOURNAL_SCHEMA_VERSION,
            entries: Vec::new(),
        }
    }
}

impl TxJournal {
    pub fn load_or_empty(path: &Path) -> Result<Self, JournalError> {
        if !path.is_file() {
            return Ok(Self::default());
        }
        let raw = std::fs::read_to_string(path)?;
        let parsed: Self = serde_json::from_str(raw.trim_start_matches('\u{feff}'))?;
        Ok(parsed)
    }

    pub fn save_atomic(&self, path: &Path) -> Result<(), JournalError> {
        let parent = path.parent().unwrap_or_else(|| Path::new("."));
        std::fs::create_dir_all(parent)?;
        let bytes = serde_json::to_vec_pretty(self)?;
        let mut tmp = NamedTempFile::new_in(parent)?;
        tmp.write_all(&bytes)?;
        tmp.as_file().sync_all()?;
        tmp.persist(path).map_err(|e| JournalError::Io(e.error))?;
        Ok(())
    }

    /// Returns all currently held outpoints for `(chain_id_hex, account_id)`.
    pub fn reserved_outpoints(&self, chain_id_hex: &str, account_id: &str) -> HashSet<OutPoint> {
        let cid = chain_id_hex.to_ascii_lowercase();
        let mut set = HashSet::new();
        for e in &self.entries {
            if !e.state.holds_reservation() || e.chain_id_hex.to_ascii_lowercase() != cid {
                continue;
            }
            // Also block cross-account reservations on the same chain if sharing ownership.
            let _ = account_id;
            for r in &e.reserved_inputs {
                if let Ok(txid) = Hash384::from_hex(&r.txid_hex) {
                    set.insert(OutPoint {
                        txid,
                        output_index: r.output_index,
                    });
                }
            }
        }
        set
    }

    /// Maps `approval_key -> entry` for fast idempotent duplicate-click checking.
    pub fn find_by_approval(&self, approval_key: &str) -> Option<&JournalEntry> {
        self.entries.iter().find(|e| e.approval_key == approval_key)
    }

    /// Atomically reserves inputs for a new user-approved intent.
    /// Rejects duplicate `approval_key` or any already-reserved outpoint.
    pub fn reserve(&mut self, entry: JournalEntry) -> Result<(), JournalError> {
        if self.find_by_approval(&entry.approval_key).is_some() {
            return Err(JournalError::DuplicateApproval(entry.approval_key));
        }
        let active_keys: HashSet<String> = self
            .entries
            .iter()
            .filter(|e| e.state.holds_reservation())
            .flat_map(|e| e.reserved_inputs.iter().map(ReservedOutpoint::canonical_key))
            .collect();
        for r in &entry.reserved_inputs {
            if active_keys.contains(&r.canonical_key()) {
                return Err(JournalError::OutpointReserved(r.short_outpoint()));
            }
        }
        self.entries.insert(0, entry);
        Ok(())
    }

    /// Transitions an entry by `approval_key` using explicit lifecycle evidence.
    #[allow(clippy::too_many_arguments)]
    pub fn update_state(
        &mut self,
        approval_key: &str,
        new_state: JournalTxState,
        txid_hex: Option<String>,
        block_id_hex: Option<String>,
        block_height: Option<u64>,
        last_error: Option<String>,
        now_unix: u64,
    ) -> Result<(), JournalError> {
        let e = self
            .entries
            .iter_mut()
            .find(|e| e.approval_key == approval_key)
            .ok_or(JournalError::NotFound)?;
        e.state = new_state;
        if let Some(tid) = txid_hex {
            e.txid_hex = Some(tid);
        }
        if block_id_hex.is_some() {
            e.block_id_hex = block_id_hex;
        }
        if block_height.is_some() {
            e.block_height = block_height;
        }
        e.last_error = last_error;
        e.updated_unix = now_unix;
        Ok(())
    }

    /// Allows abandoning an unsigned `Draft` explicitly. Refuses releasing
    /// `Signed` / `UncertainBroadcast` / `Accepted` without chain/mempool evidence.
    pub fn abandon_draft(&mut self, approval_key: &str, now_unix: u64) -> Result<(), JournalError> {
        let e = self
            .entries
            .iter_mut()
            .find(|e| e.approval_key == approval_key)
            .ok_or(JournalError::NotFound)?;
        if e.state != JournalTxState::Draft {
            return Err(JournalError::UnsafeRelease(e.state));
        }
        e.state = JournalTxState::Dropped;
        e.updated_unix = now_unix;
        Ok(())
    }

    /// Reconciles active entries against canonical confirmations and mempool presence.
    /// Never releases `UncertainBroadcast` entries purely because time elapsed!
    pub fn reconcile(
        &mut self,
        confirmed: &HashMap<String, (String, u64)>, // txid -> (block_id, height)
        in_mempool: &HashSet<String>,
        detached_txids: &HashSet<String>,
        now_unix: u64,
    ) {
        for e in &mut self.entries {
            let Some(ref tid) = e.txid_hex else { continue };
            let tl = tid.to_ascii_lowercase();
            if let Some((bid, h)) = confirmed.get(&tl) {
                e.state = JournalTxState::Confirmed;
                e.block_id_hex = Some(bid.clone());
                e.block_height = Some(*h);
                e.last_error = None;
                e.updated_unix = now_unix;
            } else if detached_txids.contains(&tl) {
                if in_mempool.contains(&tl) {
                    e.state = JournalTxState::ReturnedToMempool;
                } else {
                    e.state = JournalTxState::Detached;
                }
                e.updated_unix = now_unix;
            } else if in_mempool.contains(&tl) && matches!(e.state, JournalTxState::UncertainBroadcast | JournalTxState::Signed) {
                e.state = JournalTxState::Accepted;
                e.last_error = None;
                e.updated_unix = now_unix;
            }
        }
    }

    /// Returns the most recent pending TxID when an account has pending outgoing tx(s)
    /// and zero remaining free spendable balance (unconfirmed-change case).
    pub fn pending_change_txid(&self, chain_id_hex: &str, account_id: &str) -> Option<String> {
        let cid = chain_id_hex.to_ascii_lowercase();
        self.entries
            .iter()
            .find(|e| {
                e.chain_id_hex.to_ascii_lowercase() == cid
                    && e.account_id == account_id
                    && matches!(
                        e.state,
                        JournalTxState::Accepted
                            | JournalTxState::UncertainBroadcast
                            | JournalTxState::ReturnedToMempool
                    )
            })
            .and_then(|e| e.txid_hex.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn journal_idempotency_reservations_and_safe_reconcile() {
        let cid = "5c6927e9dd08ceea857ea9dd0367b79456eee8d650de72bcfb74e016ea0fa0cf";
        let op1 = format!("{:096x}", 1);
        let op2 = format!("{:096x}", 2);
        let mut j = TxJournal::default();

        let e1 = JournalEntry {
            approval_key: "app-1".into(),
            chain_id_hex: cid.into(),
            account_id: "acct-a".into(),
            intent: "send".into(),
            state: JournalTxState::UncertainBroadcast,
            txid_hex: Some(format!("{:096x}", 10)),
            reserved_inputs: vec![ReservedOutpoint {
                chain_id_hex: cid.into(),
                account_id: "acct-a".into(),
                txid_hex: op1.clone(),
                output_index: 0,
            }],
            change_outpoint: None,
            recipient_summary: "ut21...".into(),
            amount_atomic: "100000000".into(),
            fee_atomic: "1".into(),
            burn_atomic: "0".into(),
            created_unix: 100,
            updated_unix: 100,
            block_id_hex: None,
            block_height: None,
            note: None,
            last_error: Some("timeout".into()),
        };
        j.reserve(e1.clone()).unwrap();
        // Duplicate click rejected
        assert!(matches!(j.reserve(e1), Err(JournalError::DuplicateApproval(_))));
        // Different approval reusing same outpoint rejected
        let conflict = JournalEntry {
            approval_key: "app-2".into(),
            chain_id_hex: cid.into(),
            account_id: "acct-a".into(),
            intent: "send".into(),
            state: JournalTxState::Draft,
            txid_hex: None,
            reserved_inputs: vec![ReservedOutpoint {
                chain_id_hex: cid.into(),
                account_id: "acct-a".into(),
                txid_hex: op1.clone(),
                output_index: 0,
            }],
            change_outpoint: None,
            recipient_summary: "ut21...".into(),
            amount_atomic: "50000000".into(),
            fee_atomic: "1".into(),
            burn_atomic: "0".into(),
            created_unix: 101,
            updated_unix: 101,
            block_id_hex: None,
            block_height: None,
            note: None,
            last_error: None,
        };
        assert!(matches!(j.reserve(conflict), Err(JournalError::OutpointReserved(_))));
        // Cannot abandon uncertain broadcast by timeout
        assert!(matches!(j.abandon_draft("app-1", 999999), Err(JournalError::UnsafeRelease(_))));
        // Reconcile with empty chain/mempool preserves reservation
        j.reconcile(&HashMap::new(), &HashSet::new(), &HashSet::new(), 999999);
        assert_eq!(j.reserved_outpoints(cid, "acct-a").len(), 1);
        assert_eq!(j.pending_change_txid(cid, "acct-a"), Some(format!("{:096x}", 10)));

        // Second independent payment using op2 succeeds concurrently!
        let e2 = JournalEntry {
            approval_key: "app-3".into(),
            chain_id_hex: cid.into(),
            account_id: "acct-a".into(),
            intent: "send".into(),
            state: JournalTxState::Draft,
            txid_hex: None,
            reserved_inputs: vec![ReservedOutpoint {
                chain_id_hex: cid.into(),
                account_id: "acct-a".into(),
                txid_hex: op2,
                output_index: 0,
            }],
            change_outpoint: None,
            recipient_summary: "ut21...".into(),
            amount_atomic: "100000000".into(),
            fee_atomic: "1".into(),
            burn_atomic: "0".into(),
            created_unix: 102,
            updated_unix: 102,
            block_id_hex: None,
            block_height: None,
            note: None,
            last_error: None,
        };
        j.reserve(e2).unwrap();
        assert_eq!(j.reserved_outpoints(cid, "acct-a").len(), 2);
        // Draft can be abandoned cleanly
        j.abandon_draft("app-3", 103).unwrap();
        assert_eq!(j.reserved_outpoints(cid, "acct-a").len(), 1);

        // Reconcile confirmed releases op1
        let mut conf = HashMap::new();
        conf.insert(format!("{:096x}", 10), (format!("{:096x}", 99), 500));
        j.reconcile(&conf, &HashSet::new(), &HashSet::new(), 105);
        assert_eq!(j.reserved_outpoints(cid, "acct-a").len(), 0);
        assert_eq!(j.pending_change_txid(cid, "acct-a"), None);

        // Persist round-trip
        let td = tempfile::tempdir().unwrap();
        let p = td.path().join("tx_journal.json");
        j.save_atomic(&p).unwrap();
        let loaded = TxJournal::load_or_empty(&p).unwrap();
        assert_eq!(loaded.entries.len(), 2);
    }
}
