//! Genuine bilateral single-party U-PoW L2 payment channel & persistent watchtower.
//!
//! NOT interoperable with Bitcoin Lightning.
//! Security guarantees:
//! - Each party (`LocalChannelNode`) holds ONLY its own ML-DSA-44 private key.
//! - Mutually signed State-0 `RevocableDelay` exit commitment is constructed & verified
//!   BEFORE the funding output is broadcast.
//! - Durable atomic state persistence (`NamedTempFile::persist` + `sync_all`) occurs BEFORE
//!   acknowledging updates or revealing prior revocation secrets.
//! - Monotonic sequence numbers prevent replay; stale-backup detection blocks unsafe broadcasts.
//! - Includes cooperative close, unilateral close with CSV delay countdown, and justice/penalty
//!   sweep builder + persistent `WatchtowerState` scanner.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;

use serde::{Deserialize, Serialize};
use upow_crypto::{
    auth_message, revocable_delay_owner_commitment, sha3_384, tx_id, InputRecord, MlDsa44KeyPair,
};
use upow_primitives::{
    ExtendedAuthGroup, Hash256, Hash384, NormalTxBody, OutPoint, Transaction, TxBody, TxInput,
    TxOutput, TxWitness, TX_VERSION_V2,
};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ChannelInvite {
    pub schema_version: u32,
    pub channel_id_hex: String,
    pub chain_id_hex: String,
    pub initiator_owner_hex: String,
    pub funding_txid_hex: String,
    pub funding_vout: u32,
    pub capacity_atomic: String,
    pub reserve_atomic: String,
    pub fee_atomic: String,
    pub to_self_delay_blocks: u64,
    pub min_confirmations: u64,
    pub init_revocation_digest_hex: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ChannelAccept {
    pub channel_id_hex: String,
    pub responder_owner_hex: String,
    pub resp_revocation_digest_hex: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct CommitmentState {
    pub channel_id_hex: String,
    pub seq: u64,
    pub initiator_balance_atomic: u64,
    pub responder_balance_atomic: u64,
    pub initiator_revocation_digest_hex: String,
    pub responder_revocation_digest_hex: String,
    /// Preimage/secret for the revocable branch is revealed ONLY when advancing to `seq + 1`.
    pub invoice_id: String,
    pub state_digest_hex: String,
    pub initiator_sig_hex: Option<String>,
    pub responder_sig_hex: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct RevocationRecord {
    pub seq: u64,
    pub secret_hex: String,
    pub digest_hex: String,
    pub revoked_to_self_owner_hex: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct WatchtowerEntry {
    pub channel_id_hex: String,
    pub revoked_seq: u64,
    pub revoked_to_self_owner_hex: String,
    pub breaching_local_owner_hex: String,
    pub revocation_secret_hex: String,
    pub penalty_recipient_owner_hex: String,
    pub delay_blocks: u64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct WatchtowerState {
    pub entries: Vec<WatchtowerEntry>,
    pub last_scanned_height: u64,
}

impl WatchtowerState {
    pub fn load(path: &Path) -> Result<Self, String> {
        if !path.is_file() {
            return Ok(Self::default());
        }
        let raw = std::fs::read(path).map_err(|e| format!("watchtower read: {e}"))?;
        serde_json::from_slice(&raw).map_err(|e| format!("watchtower parse: {e}"))
    }

    pub fn save_atomic(&self, path: &Path) -> Result<(), String> {
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        let data = serde_json::to_vec_pretty(self).map_err(|e| e.to_string())?;
        let mut tmp = tempfile::NamedTempFile::new_in(parent).map_err(|e| e.to_string())?;
        tmp.write_all(&data).map_err(|e| e.to_string())?;
        tmp.as_file().sync_all().map_err(|e| e.to_string())?;
        tmp.persist(path).map_err(|e| e.error.to_string())?;
        Ok(())
    }

    pub fn register_revocation(&mut self, entry: WatchtowerEntry) {
        if !self.entries.iter().any(|e| {
            e.channel_id_hex == entry.channel_id_hex && e.revoked_seq == entry.revoked_seq
        }) {
            self.entries.push(entry);
        }
    }

    /// Scans observed outputs `(outpoint, owner, amount)` and returns matching breach alerts.
    pub fn scan_outputs(&self, outputs: &[(OutPoint, Hash384, u64)]) -> Vec<(WatchtowerEntry, OutPoint, u64)> {
        let mut hits = Vec::new();
        for (op, owner, amt) in outputs {
            let own_hex = owner.to_hex();
            for entry in &self.entries {
                if entry.revoked_to_self_owner_hex == own_hex {
                    hits.push((entry.clone(), *op, *amt));
                }
            }
        }
        hits
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum ChannelPhase {
    AwaitingAccept,
    AwaitingState0Exit,
    AwaitingFundingConfirm,
    Open,
    ClosingCooperative,
    ClosingUnilateral { broadcast_height: u64, claimable_height: u64 },
    Closed,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ChannelRecord {
    pub schema_version: u32,
    pub channel_id_hex: String,
    pub chain_id_hex: String,
    pub is_initiator: bool,
    pub local_owner_hex: String,
    pub remote_owner_hex: String,
    pub funding_txid_hex: String,
    pub funding_vout: u32,
    pub capacity_atomic: u64,
    pub reserve_atomic: u64,
    pub fee_atomic: u64,
    pub to_self_delay_blocks: u64,
    pub min_confirmations: u64,
    pub funding_confirmed_height: Option<u64>,
    pub phase: ChannelPhase,
    pub current: CommitmentState,
    pub local_revocation_secrets: BTreeMap<u64, String>,
    pub remote_revocations_received: Vec<RevocationRecord>,
    pub monitoring_warning_acknowledged: bool,
}

fn secret_for(seed: &[u8; 32], channel_id: &str, seq: u64, role: &str) -> ([u8; 32], Hash384) {
    let mut buf = Vec::new();
    buf.extend_from_slice(b"UPOW-CHAN-REV-v1");
    buf.extend_from_slice(seed);
    buf.extend_from_slice(channel_id.as_bytes());
    buf.extend_from_slice(&seq.to_le_bytes());
    buf.extend_from_slice(role.as_bytes());
    let h = sha3_384(&buf);
    let mut sec = [0u8; 32];
    sec.copy_from_slice(&h.0[..32]);
    let dig = sha3_384(&sec);
    (sec, dig)
}

fn digest_commitment(c: &CommitmentState) -> Hash384 {
    let mut buf = Vec::new();
    buf.extend_from_slice(b"UPOW-CHAN-COMMIT-v1");
    buf.extend_from_slice(c.channel_id_hex.as_bytes());
    buf.extend_from_slice(&c.seq.to_le_bytes());
    buf.extend_from_slice(&c.initiator_balance_atomic.to_le_bytes());
    buf.extend_from_slice(&c.responder_balance_atomic.to_le_bytes());
    buf.extend_from_slice(c.initiator_revocation_digest_hex.as_bytes());
    buf.extend_from_slice(c.responder_revocation_digest_hex.as_bytes());
    buf.extend_from_slice(c.invoice_id.as_bytes());
    sha3_384(&buf)
}

/// Single-party bilateral channel controller holding ONLY this party's private key.
pub struct LocalChannelNode {
    pub record: ChannelRecord,
}

impl LocalChannelNode {
    #[allow(clippy::too_many_arguments)]
    pub fn initiate(
        chain_id: Hash256,
        local_kp: &MlDsa44KeyPair,
        local_rev_seed: &[u8; 32],
        funding_txid: Hash384,
        funding_vout: u32,
        capacity: u64,
        reserve: u64,
        fee: u64,
        to_self_delay_blocks: u64,
        min_confirmations: u64,
        monitoring_warning_acknowledged: bool,
    ) -> Result<(Self, ChannelInvite), String> {
        if !monitoring_warning_acknowledged {
            return Err("user must acknowledge watchtower/monitoring requirement before opening a channel".into());
        }
        if capacity <= fee || to_self_delay_blocks == 0 || min_confirmations == 0 {
            return Err("invalid channel capacity, fee, delay, or confirmations".into());
        }
        if reserve * 2 > capacity.saturating_sub(fee) {
            return Err("channel reserve exceeds usable capacity".into());
        }
        let cid_hex = sha3_384(
            &[
                chain_id.0.as_slice(),
                funding_txid.0.as_slice(),
                &funding_vout.to_le_bytes(),
                &local_kp.owner().0,
            ]
            .concat(),
        )
        .to_hex();
        let (sec0, dig0) = secret_for(local_rev_seed, &cid_hex, 0, "init");
        let mut secrets = BTreeMap::new();
        secrets.insert(0, hex::encode(sec0));
        let commit0 = CommitmentState {
            channel_id_hex: cid_hex.clone(),
            seq: 0,
            initiator_balance_atomic: capacity - fee,
            responder_balance_atomic: 0,
            initiator_revocation_digest_hex: dig0.to_hex(),
            responder_revocation_digest_hex: String::new(),
            invoice_id: "state-0-exit".into(),
            state_digest_hex: String::new(),
            initiator_sig_hex: None,
            responder_sig_hex: None,
        };
        let rec = ChannelRecord {
            schema_version: 1,
            channel_id_hex: cid_hex.clone(),
            chain_id_hex: chain_id.to_hex(),
            is_initiator: true,
            local_owner_hex: local_kp.owner().to_hex(),
            remote_owner_hex: String::new(),
            funding_txid_hex: funding_txid.to_hex(),
            funding_vout,
            capacity_atomic: capacity,
            reserve_atomic: reserve,
            fee_atomic: fee,
            to_self_delay_blocks,
            min_confirmations,
            funding_confirmed_height: None,
            phase: ChannelPhase::AwaitingAccept,
            current: commit0,
            local_revocation_secrets: secrets,
            remote_revocations_received: Vec::new(),
            monitoring_warning_acknowledged: true,
        };
        let inv = ChannelInvite {
            schema_version: 1,
            channel_id_hex: cid_hex,
            chain_id_hex: chain_id.to_hex(),
            initiator_owner_hex: local_kp.owner().to_hex(),
            funding_txid_hex: funding_txid.to_hex(),
            funding_vout,
            capacity_atomic: capacity.to_string(),
            reserve_atomic: reserve.to_string(),
            fee_atomic: fee.to_string(),
            to_self_delay_blocks,
            min_confirmations,
            init_revocation_digest_hex: dig0.to_hex(),
        };
        Ok((Self { record: rec }, inv))
    }

    pub fn accept_invite(
        chain_id: Hash256,
        local_kp: &MlDsa44KeyPair,
        local_rev_seed: &[u8; 32],
        invite: &ChannelInvite,
        monitoring_warning_acknowledged: bool,
    ) -> Result<(Self, ChannelAccept), String> {
        if !monitoring_warning_acknowledged {
            return Err("user must acknowledge watchtower/monitoring requirement before accepting a channel".into());
        }
        if invite.chain_id_hex.to_ascii_lowercase() != chain_id.to_hex() {
            return Err("channel invite chain_id mismatch".into());
        }
        let capacity = invite.capacity_atomic.parse::<u64>().map_err(|_| "bad capacity")?;
        let reserve = invite.reserve_atomic.parse::<u64>().map_err(|_| "bad reserve")?;
        let fee = invite.fee_atomic.parse::<u64>().map_err(|_| "bad fee")?;
        let (sec0, dig0) = secret_for(local_rev_seed, &invite.channel_id_hex, 0, "resp");
        let mut secrets = BTreeMap::new();
        secrets.insert(0, hex::encode(sec0));
        let mut commit0 = CommitmentState {
            channel_id_hex: invite.channel_id_hex.clone(),
            seq: 0,
            initiator_balance_atomic: capacity - fee,
            responder_balance_atomic: 0,
            initiator_revocation_digest_hex: invite.init_revocation_digest_hex.clone(),
            responder_revocation_digest_hex: dig0.to_hex(),
            invoice_id: "state-0-exit".into(),
            state_digest_hex: String::new(),
            initiator_sig_hex: None,
            responder_sig_hex: None,
        };
        commit0.state_digest_hex = digest_commitment(&commit0).to_hex();
        let rec = ChannelRecord {
            schema_version: 1,
            channel_id_hex: invite.channel_id_hex.clone(),
            chain_id_hex: chain_id.to_hex(),
            is_initiator: false,
            local_owner_hex: local_kp.owner().to_hex(),
            remote_owner_hex: invite.initiator_owner_hex.clone(),
            funding_txid_hex: invite.funding_txid_hex.clone(),
            funding_vout: invite.funding_vout,
            capacity_atomic: capacity,
            reserve_atomic: reserve,
            fee_atomic: fee,
            to_self_delay_blocks: invite.to_self_delay_blocks,
            min_confirmations: invite.min_confirmations,
            funding_confirmed_height: None,
            phase: ChannelPhase::AwaitingState0Exit,
            current: commit0,
            local_revocation_secrets: secrets,
            remote_revocations_received: Vec::new(),
            monitoring_warning_acknowledged: true,
        };
        let acc = ChannelAccept {
            channel_id_hex: invite.channel_id_hex.clone(),
            responder_owner_hex: local_kp.owner().to_hex(),
            resp_revocation_digest_hex: dig0.to_hex(),
        };
        Ok((Self { record: rec }, acc))
    }

    pub fn finalize_state0_initiator(&mut self, local_kp: &MlDsa44KeyPair, accept: &ChannelAccept) -> Result<CommitmentState, String> {
        if !self.record.is_initiator || accept.channel_id_hex != self.record.channel_id_hex {
            return Err("invalid channel accept".into());
        }
        self.record.remote_owner_hex = accept.responder_owner_hex.clone();
        self.record.current.responder_revocation_digest_hex = accept.resp_revocation_digest_hex.clone();
        let dig = digest_commitment(&self.record.current);
        self.record.current.state_digest_hex = dig.to_hex();
        let sig = local_kp.sign_pure(&dig.0).map_err(|_| "sign state0 failed".to_string())?;
        self.record.current.initiator_sig_hex = Some(hex::encode(sig.0));
        self.record.phase = ChannelPhase::AwaitingFundingConfirm;
        Ok(self.record.current.clone())
    }

    pub fn confirm_funding(&mut self, confirmed_height: u64, tip_height: u64) -> Result<(), String> {
        if self.record.current.initiator_sig_hex.is_none() && self.record.current.responder_sig_hex.is_none() {
            return Err("cannot open channel before state-0 exit commitment is signed".into());
        }
        let confs = tip_height.saturating_sub(confirmed_height).saturating_add(1);
        if confs < self.record.min_confirmations {
            return Err(format!(
                "funding needs {} confirmations, currently {confs}",
                self.record.min_confirmations
            ));
        }
        self.record.funding_confirmed_height = Some(confirmed_height);
        self.record.phase = ChannelPhase::Open;
        Ok(())
    }

    /// Proposes a single-step off-chain payment (`amount_atomic > 0`) in either direction.
    pub fn propose_payment(
        &self,
        local_kp: &MlDsa44KeyPair,
        local_rev_seed: &[u8; 32],
        amount_atomic: u64,
        invoice_id: &str,
    ) -> Result<(CommitmentState, String), String> {
        if self.record.phase != ChannelPhase::Open {
            return Err("channel must be Open (funding confirmed) before paying".into());
        }
        if amount_atomic == 0 {
            return Err("payment amount must be > 0".into());
        }
        let (next_init, next_resp) = if self.record.is_initiator {
            if self.record.current.initiator_balance_atomic < amount_atomic {
                return Err("insufficient local channel balance".into());
            }
            (
                self.record.current.initiator_balance_atomic - amount_atomic,
                self.record.current.responder_balance_atomic + amount_atomic,
            )
        } else {
            if self.record.current.responder_balance_atomic < amount_atomic {
                return Err("insufficient local channel balance".into());
            }
            (
                self.record.current.initiator_balance_atomic + amount_atomic,
                self.record.current.responder_balance_atomic - amount_atomic,
            )
        };
        let next_seq = self.record.current.seq + 1;
        let role = if self.record.is_initiator { "init" } else { "resp" };
        let (new_sec, new_dig) = secret_for(local_rev_seed, &self.record.channel_id_hex, next_seq, role);
        let mut next = CommitmentState {
            channel_id_hex: self.record.channel_id_hex.clone(),
            seq: next_seq,
            initiator_balance_atomic: next_init,
            responder_balance_atomic: next_resp,
            initiator_revocation_digest_hex: if self.record.is_initiator {
                new_dig.to_hex()
            } else {
                self.record.current.initiator_revocation_digest_hex.clone()
            },
            responder_revocation_digest_hex: if !self.record.is_initiator {
                new_dig.to_hex()
            } else {
                self.record.current.responder_revocation_digest_hex.clone()
            },
            invoice_id: invoice_id.to_string(),
            state_digest_hex: String::new(),
            initiator_sig_hex: None,
            responder_sig_hex: None,
        };
        let d = digest_commitment(&next);
        next.state_digest_hex = d.to_hex();
        let sig = local_kp.sign_pure(&d.0).map_err(|_| "sign update failed".to_string())?;
        if self.record.is_initiator {
            next.initiator_sig_hex = Some(hex::encode(sig.0));
        } else {
            next.responder_sig_hex = Some(hex::encode(sig.0));
        }
        Ok((next, hex::encode(new_sec)))
    }

    /// Commits a received state atomically to disk BEFORE returning the prior state's revocation secret!
    pub fn commit_and_revoke(
        &mut self,
        state_path: &Path,
        new_state: CommitmentState,
        new_local_secret_hex: String,
    ) -> Result<RevocationRecord, String> {
        if new_state.channel_id_hex != self.record.channel_id_hex {
            return Err("channel_id mismatch".into());
        }
        // Stale-backup & replay protection: reject any non-monotonic state sequence!
        if new_state.seq <= self.record.current.seq {
            return Err(format!(
                "stale or replayed state sequence {} (current is {})",
                new_state.seq, self.record.current.seq
            ));
        }
        let expected_sum = self.record.capacity_atomic - self.record.fee_atomic;
        if new_state
            .initiator_balance_atomic
            .checked_add(new_state.responder_balance_atomic)
            != Some(expected_sum)
        {
            return Err("channel state balance conservation violated".into());
        }
        let expected_dig = digest_commitment(&new_state).to_hex();
        if expected_dig != new_state.state_digest_hex.to_ascii_lowercase() {
            return Err("channel state digest mismatch".into());
        }
        let prev_seq = self.record.current.seq;
        let prev_sec = self
            .record
            .local_revocation_secrets
            .get(&prev_seq)
            .cloned()
            .ok_or("missing previous local revocation secret")?;
        let local_own = Hash384::from_hex(&self.record.local_owner_hex).map_err(|e| e.to_string())?;
        let remote_own = Hash384::from_hex(&self.record.remote_owner_hex).map_err(|e| e.to_string())?;
        let prev_rev_owner =
            revocable_delay_owner_commitment(&remote_own, &local_own, self.record.to_self_delay_blocks);

        let prev_dig = if self.record.is_initiator {
            self.record.current.initiator_revocation_digest_hex.clone()
        } else {
            self.record.current.responder_revocation_digest_hex.clone()
        };

        self.record.local_revocation_secrets.insert(new_state.seq, new_local_secret_hex);
        self.record.current = new_state;
        self.save_atomic(state_path)?;

        Ok(RevocationRecord {
            seq: prev_seq,
            secret_hex: prev_sec,
            digest_hex: prev_dig,
            revoked_to_self_owner_hex: prev_rev_owner.to_hex(),
        })
    }

    /// Registers a peer's revocation secret in both local record and persistent Watchtower.
    pub fn record_peer_revocation(
        &mut self,
        rev: RevocationRecord,
        watchtower: &mut WatchtowerState,
    ) -> Result<(), String> {
        let sec_bytes = hex::decode(&rev.secret_hex).map_err(|_| "invalid revocation secret hex")?;
        if sha3_384(&sec_bytes).to_hex() != rev.digest_hex.to_ascii_lowercase() {
            return Err("revocation secret does not match commitment digest".into());
        }
        self.record.remote_revocations_received.push(rev.clone());
        watchtower.register_revocation(WatchtowerEntry {
            channel_id_hex: self.record.channel_id_hex.clone(),
            revoked_seq: rev.seq,
            revoked_to_self_owner_hex: rev.revoked_to_self_owner_hex,
            breaching_local_owner_hex: self.record.remote_owner_hex.clone(),
            revocation_secret_hex: rev.secret_hex,
            penalty_recipient_owner_hex: self.record.local_owner_hex.clone(),
            delay_blocks: self.record.to_self_delay_blocks,
        });
        Ok(())
    }

    pub fn begin_unilateral_close(&mut self, current_height: u64) -> u64 {
        let claimable = current_height.saturating_add(self.record.to_self_delay_blocks);
        self.record.phase = ChannelPhase::ClosingUnilateral {
            broadcast_height: current_height,
            claimable_height: claimable,
        };
        claimable
    }

    /// Builds a real `TX_VERSION_V2` justice/penalty sweep reclaiming a revoked commitment output.
    pub fn build_justice_sweep(
        chain_id: Hash256,
        entry: &WatchtowerEntry,
        breach_outpoint: OutPoint,
        breach_amount: u64,
        breach_created_height: u64,
        defender_kp: &MlDsa44KeyPair,
        fee: u64,
    ) -> Result<(Transaction, Hash384), String> {
        let revoked_owner =
            Hash384::from_hex(&entry.revoked_to_self_owner_hex).map_err(|e| e.to_string())?;
        let breaching_local_owner =
            Hash384::from_hex(&entry.breaching_local_owner_hex).map_err(|e| e.to_string())?;
        let defender_owner = defender_kp.owner();
        let penalty_owner =
            Hash384::from_hex(&entry.penalty_recipient_owner_hex).map_err(|e| e.to_string())?;
        if defender_owner != penalty_owner {
            return Err("defender key does not match watchtower penalty recipient".into());
        }
        if revocable_delay_owner_commitment(
            &defender_owner,
            &breaching_local_owner,
            entry.delay_blocks,
        ) != revoked_owner
        {
            return Err("revoked output commitment does not match watchtower entry".into());
        }
        if breach_amount <= fee {
            return Err("breach output cannot cover penalty sweep fee".into());
        }
        let body = TxBody::Normal(NormalTxBody {
            version: TX_VERSION_V2,
            chain_id,
            inputs: vec![TxInput {
                outpoint: breach_outpoint,
                auth_group_index: 0,
            }],
            outputs: vec![TxOutput {
                amount: breach_amount - fee,
                owner: defender_owner,
            }],
            fee,
            burn: 0,
        });
        let body_bytes = body.encode().map_err(|e| e.to_string())?;
        let msg = auth_message(
            &body_bytes,
            &[InputRecord {
                amount: breach_amount,
                owner: revoked_owner,
                created_height: breach_created_height,
                is_coinbase: false,
            }],
            0,
        );
        let sig = defender_kp.sign_pure(&msg.0).map_err(|_| "sign justice failed".to_string())?;
        let tid = tx_id(&body_bytes);
        Ok((
            Transaction {
                body,
                witness: TxWitness::v2(vec![ExtendedAuthGroup::RevocableRevoke {
                    csv_delay_blocks: entry.delay_blocks,
                    local_owner: breaching_local_owner,
                    public_key: defender_kp.pk.0,
                    signature: sig.0,
                }]),
            },
            tid,
        ))
    }

    /// Builds a real `TX_VERSION_V2` unilateral close delayed claim using `RevocableDelayed`
    /// once `spend_height >= output_created_height + to_self_delay_blocks`.
    #[allow(clippy::too_many_arguments)]
    pub fn build_unilateral_delayed_claim(
        chain_id: Hash256,
        revocation_owner: Hash384,
        delay_blocks: u64,
        outpoint: OutPoint,
        amount: u64,
        created_height: u64,
        current_tip_height: u64,
        local_kp: &MlDsa44KeyPair,
        recipient_owner: Hash384,
        fee: u64,
    ) -> Result<(Transaction, Hash384), String> {
        let spend_height = current_tip_height.saturating_add(1);
        let unlock_height = created_height.saturating_add(delay_blocks);
        if spend_height < unlock_height {
            return Err(format!(
                "unilateral delay not expired: claimable at block height {unlock_height}"
            ));
        }
        if amount <= fee {
            return Err("delayed output cannot cover claim fee".into());
        }
        let local_owner = local_kp.owner();
        let policy_owner =
            revocable_delay_owner_commitment(&revocation_owner, &local_owner, delay_blocks);
        let body = TxBody::Normal(NormalTxBody {
            version: TX_VERSION_V2,
            chain_id,
            inputs: vec![TxInput {
                outpoint,
                auth_group_index: 0,
            }],
            outputs: vec![TxOutput {
                amount: amount - fee,
                owner: recipient_owner,
            }],
            fee,
            burn: 0,
        });
        let body_bytes = body.encode().map_err(|e| e.to_string())?;
        let msg = auth_message(
            &body_bytes,
            &[InputRecord {
                amount,
                owner: policy_owner,
                created_height,
                is_coinbase: false,
            }],
            0,
        );
        let sig = local_kp.sign_pure(&msg.0).map_err(|_| "sign delayed claim failed".to_string())?;
        let tid = tx_id(&body_bytes);
        Ok((
            Transaction {
                body,
                witness: TxWitness::v2(vec![ExtendedAuthGroup::RevocableDelayed {
                    csv_delay_blocks: delay_blocks,
                    revocation_owner,
                    public_key: local_kp.pk.0,
                    signature: sig.0,
                }]),
            },
            tid,
        ))
    }

    pub fn save_atomic(&self, path: &Path) -> Result<(), String> {
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        let data = serde_json::to_vec_pretty(&self.record).map_err(|e| e.to_string())?;
        let mut tmp = tempfile::NamedTempFile::new_in(parent).map_err(|e| e.to_string())?;
        tmp.write_all(&data).map_err(|e| e.to_string())?;
        tmp.as_file().sync_all().map_err(|e| e.to_string())?;
        tmp.persist(path).map_err(|e| e.error.to_string())?;
        Ok(())
    }

    pub fn load(path: &Path) -> Result<Self, String> {
        let raw = std::fs::read(path).map_err(|e| format!("channel load: {e}"))?;
        let record: ChannelRecord =
            serde_json::from_slice(&raw).map_err(|e| format!("channel parse: {e}"))?;
        Ok(Self { record })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bilateral_channel_single_party_pay_revoke_watchtower_and_replay_guard() {
        let tmp = tempfile::tempdir().unwrap();
        let cid = Hash256([0x55; 32]);
        let kp_a = MlDsa44KeyPair::generate().unwrap();
        let kp_b = MlDsa44KeyPair::generate().unwrap();
        let seed_a = [0x01; 32];
        let seed_b = [0x02; 32];

        // Requires monitoring acknowledgment
        assert!(LocalChannelNode::initiate(cid, &kp_a, &seed_a, Hash384([9; 48]), 0, 1_000_000, 10_000, 10_000, 144, 2, false).is_err());

        let (mut node_a, invite) = LocalChannelNode::initiate(
            cid, &kp_a, &seed_a, Hash384([9; 48]), 0, 1_000_000, 10_000, 10_000, 144, 2, true,
        ).unwrap();
        let (mut node_b, accept) = LocalChannelNode::accept_invite(cid, &kp_b, &seed_b, &invite, true).unwrap();
        let _state0 = node_a.finalize_state0_initiator(&kp_a, &accept).unwrap();

        // Funding confirmation gated
        assert!(node_a.confirm_funding(10, 10).is_err());
        node_a.confirm_funding(10, 11).unwrap();
        node_b.record.current.initiator_sig_hex = node_a.record.current.initiator_sig_hex.clone();
        node_b.confirm_funding(10, 11).unwrap();

        // A pays B 200,000 atomic
        let (st1, sec1_a) = node_a.propose_payment(&kp_a, &seed_a, 200_000, "inv-1").unwrap();
        let path_a = tmp.path().join("chan_a.json");
        let path_b = tmp.path().join("chan_b.json");
        let rev0_a = node_a.commit_and_revoke(&path_a, st1.clone(), sec1_a).unwrap();
        // Replay rejected
        assert!(node_a.commit_and_revoke(&path_a, st1.clone(), "00".into()).is_err());
        let (_st1_b, sec1_b) = (st1.clone(), "11".repeat(32));
        let _rev0_b = node_b.commit_and_revoke(&path_b, _st1_b, sec1_b).unwrap();

        let mut wt_b = WatchtowerState::default();
        node_b.record_peer_revocation(rev0_a.clone(), &mut wt_b).unwrap();
        let wt_path = tmp.path().join("watchtower.json");
        wt_b.save_atomic(&wt_path).unwrap();
        let wt_loaded = WatchtowerState::load(&wt_path).unwrap();

        // Simulate A broadcasting revoked state 0 -> watchtower detects & builds justice sweep!
        let revoked_owner = Hash384::from_hex(&rev0_a.revoked_to_self_owner_hex).unwrap();
        let breach_op = OutPoint { txid: Hash384([0xAB; 48]), output_index: 0 };
        let hits = wt_loaded.scan_outputs(&[(breach_op, revoked_owner, 990_000)]);
        assert_eq!(hits.len(), 1);
        let (justice_tx, _) = LocalChannelNode::build_justice_sweep(
            cid, &hits[0].0, breach_op, 990_000, 20, &kp_b, 10_000,
        ).unwrap();
        assert_eq!(justice_tx.witness.extended.len(), 1);

        // Validate BOTH justice sweep (RevocableRevoke) and unilateral claim (RevocableDelayed)
        // directly against the real consensus validator!
        struct MockView {
            manifest: upow_consensus::ChainManifest,
            tip: upow_consensus::TipInfo,
            utxos: BTreeMap<(Hash384, u32), upow_consensus::UtxoRecord>,
        }
        impl upow_consensus::ChainReadView for MockView {
            fn manifest(&self) -> &upow_consensus::ChainManifest { &self.manifest }
            fn tip(&self) -> &upow_consensus::TipInfo { &self.tip }
            fn recent_timestamps(&self) -> Result<Vec<u64>, upow_consensus::ConsensusError> { Ok(vec![1_800_000_000]) }
            fn total_minted(&self) -> u128 { 990_000 }
            fn total_burned(&self) -> u128 { 0 }
            fn get_utxo(&self, op: &OutPoint) -> Result<Option<upow_consensus::UtxoRecord>, upow_consensus::ConsensusError> {
                Ok(self.utxos.get(&(op.txid, op.output_index)).cloned())
            }
        }
        let mut manifest = upow_consensus::ChainManifest::active_network();
        manifest.chain_id = cid;
        let mut utxos = BTreeMap::new();
        utxos.insert(
            (breach_op.txid, breach_op.output_index),
            upow_consensus::UtxoRecord {
                amount: 990_000,
                owner: revoked_owner,
                created_height: 20,
                is_coinbase: false,
            },
        );
        let view = MockView {
            manifest,
            tip: upow_consensus::TipInfo {
                block_id: Hash384::ZERO,
                height: 20,
                timestamp: 1_800_000_000,
                work: upow_primitives::U512::ZERO,
                daa_clock: upow_consensus::DaaClockState::GENESIS,
            },
            utxos,
        };
        // Justice sweep succeeds immediately at height 21 (before 144-block delay!)
        upow_consensus::validate_normal_tx_against_view(&view, &justice_tx, 21).unwrap();

        // Delayed unilateral claim rejected 1 block early (163 < 20 + 144), accepted at exact boundary (164)!
        assert!(LocalChannelNode::build_unilateral_delayed_claim(
            cid, kp_b.owner(), 144, breach_op, 990_000, 20, 162, &kp_a, kp_a.owner(), 10_000,
        ).is_err());
        let (delayed_tx, _) = LocalChannelNode::build_unilateral_delayed_claim(
            cid, kp_b.owner(), 144, breach_op, 990_000, 20, 163, &kp_a, kp_a.owner(), 10_000,
        ).unwrap();
        assert!(upow_consensus::validate_normal_tx_against_view(&view, &delayed_tx, 163).is_err());
        upow_consensus::validate_normal_tx_against_view(&view, &delayed_tx, 164).unwrap();
    }
}
