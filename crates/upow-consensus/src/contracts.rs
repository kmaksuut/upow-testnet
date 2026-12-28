//! High-level builders for `TX_VERSION_V2` L1 contract primitives & Post-Quantum Lightning L2:
//! - `TimelockContract`: absolute block height (CLTV) & relative block height (CSV)
//! - `MultisigPolicy`: canonical sorted `k-of-n` ML-DSA-44 multisig (`1 <= k <= n <= 16`)
//! - `AtomicSwapHtlc`: cross-chain `SHA-256` (Bitcoin/ETH) & `SHA3-256` hashlock + refund lock
//! - `LightningChannel`: 2-of-2 funded off-chain payment channel with revocable commitment TXs,
//!   instant cooperative close, CSV-delayed force close, and immediate BOLT #3 penalty/justice tx.

use std::collections::BTreeMap;

use upow_crypto::{
    auth_message, hashlock_digest, htlc_owner_commitment, multisig_owner_commitment,
    revocable_delay_owner_commitment, timelock_owner_commitment, tx_id, InputRecord,
    MlDsa44KeyPair, Zeroizing,
};
use upow_primitives::{
    ExtendedAuthGroup, Hash256, Hash384, MultisigSigEntry, NormalTxBody, OutPoint, Transaction,
    TxBody, TxInput, TxOutput, TxWitness, HASHLOCK_ALG_SHA256, HASHLOCK_ALG_SHA3_256,
    HTLC_PREIMAGE_LEN, LOCK_MODE_ABSOLUTE_HEIGHT, LOCK_MODE_RELATIVE_HEIGHT, MAX_MULTISIG_SIGNERS,
    MLDSA44_PUBLIC_KEY_LEN, TX_VERSION_V2,
};

use crate::transition::{ConsensusError, UtxoRecord};

fn mk_v2_body(
    chain_id: Hash256,
    outpoint: OutPoint,
    outputs: Vec<TxOutput>,
    fee: u64,
    burn: u64,
) -> Result<(TxBody, Vec<u8>), ConsensusError> {
    if outputs.iter().any(|out| out.amount == 0) {
        return Err(ConsensusError::ZeroValueOutput);
    }
    let body = TxBody::Normal(NormalTxBody {
        version: TX_VERSION_V2,
        chain_id,
        inputs: vec![TxInput {
            outpoint,
            auth_group_index: 0,
        }],
        outputs,
        fee,
        burn,
    });
    let body_bytes = body.encode().map_err(|e| ConsensusError::Codec(e.to_string()))?;
    Ok((body, body_bytes))
}

fn input_rec(rec: &UtxoRecord) -> [InputRecord; 1] {
    [InputRecord {
        amount: rec.amount,
        owner: rec.owner,
        created_height: rec.created_height,
        is_coinbase: rec.is_coinbase,
    }]
}

// ============================================================================
// 1. Block-height Timelock (CLTV / CSV)
// ============================================================================

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TimelockContract {
    pub lock_mode: u8,
    pub lock_blocks: u64,
    pub inner_owner: Hash384,
}

impl TimelockContract {
    pub fn absolute(unlock_height: u64, inner_owner: Hash384) -> Result<Self, ConsensusError> {
        if unlock_height == 0 {
            return Err(ConsensusError::Codec("unlock_height must be >= 1".into()));
        }
        Ok(Self {
            lock_mode: LOCK_MODE_ABSOLUTE_HEIGHT,
            lock_blocks: unlock_height,
            inner_owner,
        })
    }

    pub fn relative(delay_blocks: u64, inner_owner: Hash384) -> Result<Self, ConsensusError> {
        if delay_blocks == 0 {
            return Err(ConsensusError::Codec("delay_blocks must be >= 1".into()));
        }
        Ok(Self {
            lock_mode: LOCK_MODE_RELATIVE_HEIGHT,
            lock_blocks: delay_blocks,
            inner_owner,
        })
    }

    pub fn owner(&self) -> Hash384 {
        timelock_owner_commitment(self.lock_mode, self.lock_blocks, &self.inner_owner)
    }

    pub fn build_spend_tx(
        &self,
        chain_id: Hash256,
        outpoint: OutPoint,
        utxo: &UtxoRecord,
        signer: &MlDsa44KeyPair,
        outputs: Vec<TxOutput>,
        fee: u64,
        burn: u64,
    ) -> Result<Transaction, ConsensusError> {
        let (body, body_bytes) = mk_v2_body(chain_id, outpoint, outputs, fee, burn)?;
        let msg = auth_message(&body_bytes, &input_rec(utxo), 0);
        let sig = signer
            .sign_pure(&msg.0)
            .map_err(|_| ConsensusError::InvalidSignature)?;
        Ok(Transaction {
            body,
            witness: TxWitness::v2(vec![ExtendedAuthGroup::Timelock {
                lock_mode: self.lock_mode,
                lock_blocks: self.lock_blocks,
                public_key: signer.pk.0,
                signature: sig.0,
            }]),
        })
    }
}

// ============================================================================
// 2. Canonical Sorted k-of-n ML-DSA-44 Multisig
// ============================================================================

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MultisigPolicy {
    pub threshold: u8,
    pub member_owners: Vec<Hash384>,
}

impl MultisigPolicy {
    /// Sorts & deduplicates member owners into canonical ascending order and validates `1 <= k <= n <= 16`.
    pub fn new(threshold: u8, mut owners: Vec<Hash384>) -> Result<Self, ConsensusError> {
        owners.sort_by(|a, b| a.0.cmp(&b.0));
        owners.dedup();
        let n = owners.len();
        if threshold == 0
            || n == 0
            || usize::from(threshold) > n
            || n > MAX_MULTISIG_SIGNERS
        {
            return Err(ConsensusError::MultisigVerificationFailed);
        }
        Ok(Self {
            threshold,
            member_owners: owners,
        })
    }

    pub fn owner(&self) -> Hash384 {
        multisig_owner_commitment(self.threshold, &self.member_owners)
    }

    pub fn build_spend_tx(
        &self,
        chain_id: Hash256,
        outpoint: OutPoint,
        utxo: &UtxoRecord,
        signers: &[&MlDsa44KeyPair],
        outputs: Vec<TxOutput>,
        fee: u64,
        burn: u64,
    ) -> Result<Transaction, ConsensusError> {
        let mut matched: Vec<(u8, &MlDsa44KeyPair)> = Vec::with_capacity(signers.len());
        for &kp in signers {
            let own = kp.owner();
            let pos = self
                .member_owners
                .iter()
                .position(|m| *m == own)
                .ok_or(ConsensusError::MultisigVerificationFailed)?;
            if matched.iter().any(|(idx, _)| usize::from(*idx) == pos) {
                continue;
            }
            matched.push((pos as u8, kp));
        }
        matched.sort_by_key(|(idx, _)| *idx);
        if matched.len() < usize::from(self.threshold) {
            return Err(ConsensusError::MultisigVerificationFailed);
        }
        matched.truncate(usize::from(self.threshold));

        let (body, body_bytes) = mk_v2_body(chain_id, outpoint, outputs, fee, burn)?;
        let msg = auth_message(&body_bytes, &input_rec(utxo), 0);
        let mut signatures = Vec::with_capacity(matched.len());
        for (signer_index, kp) in matched {
            let sig = kp
                .sign_pure(&msg.0)
                .map_err(|_| ConsensusError::MultisigVerificationFailed)?;
            signatures.push(MultisigSigEntry {
                signer_index,
                public_key: kp.pk.0,
                signature: sig.0,
            });
        }
        Ok(Transaction {
            body,
            witness: TxWitness::v2(vec![ExtendedAuthGroup::Multisig {
                threshold: self.threshold,
                member_owners: self.member_owners.clone(),
                signatures,
            }]),
        })
    }
}

// ============================================================================
// 3. Cross-Chain Atomic Swap HTLC (SHA-256 & SHA3-256)
// ============================================================================

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AtomicSwapHtlc {
    pub hash_alg: u8,
    pub hashlock: Hash256,
    pub recipient_owner: Hash384,
    pub refund_owner: Hash384,
    pub lock_mode: u8,
    pub refund_lock_blocks: u64,
}

impl AtomicSwapHtlc {
    pub fn new_sha256(
        hashlock: Hash256,
        recipient_owner: Hash384,
        refund_owner: Hash384,
        lock_mode: u8,
        refund_lock_blocks: u64,
    ) -> Result<Self, ConsensusError> {
        if refund_lock_blocks == 0
            || (lock_mode != LOCK_MODE_ABSOLUTE_HEIGHT && lock_mode != LOCK_MODE_RELATIVE_HEIGHT)
        {
            return Err(ConsensusError::HtlcVerificationFailed);
        }
        Ok(Self {
            hash_alg: HASHLOCK_ALG_SHA256,
            hashlock,
            recipient_owner,
            refund_owner,
            lock_mode,
            refund_lock_blocks,
        })
    }

    pub fn new_sha3_256(
        hashlock: Hash256,
        recipient_owner: Hash384,
        refund_owner: Hash384,
        lock_mode: u8,
        refund_lock_blocks: u64,
    ) -> Result<Self, ConsensusError> {
        if refund_lock_blocks == 0
            || (lock_mode != LOCK_MODE_ABSOLUTE_HEIGHT && lock_mode != LOCK_MODE_RELATIVE_HEIGHT)
        {
            return Err(ConsensusError::HtlcVerificationFailed);
        }
        Ok(Self {
            hash_alg: HASHLOCK_ALG_SHA3_256,
            hashlock,
            recipient_owner,
            refund_owner,
            lock_mode,
            refund_lock_blocks,
        })
    }

    pub fn owner(&self) -> Hash384 {
        htlc_owner_commitment(
            self.hash_alg,
            &self.hashlock,
            &self.recipient_owner,
            &self.refund_owner,
            self.lock_mode,
            self.refund_lock_blocks,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn build_claim_tx(
        &self,
        chain_id: Hash256,
        outpoint: OutPoint,
        utxo: &UtxoRecord,
        preimage: [u8; HTLC_PREIMAGE_LEN],
        recipient_kp: &MlDsa44KeyPair,
        outputs: Vec<TxOutput>,
        fee: u64,
    ) -> Result<Transaction, ConsensusError> {
        let _ = hashlock_digest(self.hash_alg, &preimage)
            .ok_or(ConsensusError::HtlcVerificationFailed)?;
        let (body, body_bytes) = mk_v2_body(chain_id, outpoint, outputs, fee, 0)?;
        let msg = auth_message(&body_bytes, &input_rec(utxo), 0);
        let sig = recipient_kp
            .sign_pure(&msg.0)
            .map_err(|_| ConsensusError::InvalidSignature)?;
        Ok(Transaction {
            body,
            witness: TxWitness::v2(vec![ExtendedAuthGroup::HtlcClaim {
                hash_alg: self.hash_alg,
                lock_mode: self.lock_mode,
                refund_lock_blocks: self.refund_lock_blocks,
                preimage,
                refund_owner: self.refund_owner,
                public_key: recipient_kp.pk.0,
                signature: sig.0,
            }]),
        })
    }

    pub fn build_refund_tx(
        &self,
        chain_id: Hash256,
        outpoint: OutPoint,
        utxo: &UtxoRecord,
        refund_kp: &MlDsa44KeyPair,
        outputs: Vec<TxOutput>,
        fee: u64,
    ) -> Result<Transaction, ConsensusError> {
        let (body, body_bytes) = mk_v2_body(chain_id, outpoint, outputs, fee, 0)?;
        let msg = auth_message(&body_bytes, &input_rec(utxo), 0);
        let sig = refund_kp
            .sign_pure(&msg.0)
            .map_err(|_| ConsensusError::InvalidSignature)?;
        Ok(Transaction {
            body,
            witness: TxWitness::v2(vec![ExtendedAuthGroup::HtlcRefund {
                hash_alg: self.hash_alg,
                lock_mode: self.lock_mode,
                refund_lock_blocks: self.refund_lock_blocks,
                hashlock: self.hashlock,
                recipient_owner: self.recipient_owner,
                public_key: refund_kp.pk.0,
                signature: sig.0,
            }]),
        })
    }
}

// ============================================================================
// 4. Post-Quantum Lightning L2 Payment Channel (BOLT #3 Penalty Model)
// ============================================================================

/// Exportable per-state revocation key revealed to the counterparty when advancing a channel state.
#[derive(Clone)]
pub struct RevocationSecret {
    pub pk_bytes: [u8; MLDSA44_PUBLIC_KEY_LEN],
    sk_bytes: Zeroizing<[u8; MlDsa44KeyPair::SECRET_KEY_LEN]>,
}

impl RevocationSecret {
    pub fn generate() -> Result<Self, ConsensusError> {
        let kp = MlDsa44KeyPair::generate().map_err(|_| ConsensusError::InvalidSignature)?;
        Ok(Self {
            pk_bytes: kp.pk.0,
            sk_bytes: kp.export_secret_bytes(),
        })
    }

    pub fn to_keypair(&self) -> Result<MlDsa44KeyPair, ConsensusError> {
        MlDsa44KeyPair::from_raw_parts(self.pk_bytes, *self.sk_bytes)
            .map_err(|_| ConsensusError::InvalidSignature)
    }

    pub fn owner(&self) -> Hash384 {
        upow_crypto::owner_commitment(&self.pk_bytes)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChannelSide {
    Alice,
    Bob,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChannelConfig {
    pub chain_id: Hash256,
    pub alice_owner: Hash384,
    pub bob_owner: Hash384,
    pub capacity: u64,
    pub csv_delay_blocks: u64,
    pub commitment_fee: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignedCommitment {
    pub holder: ChannelSide,
    pub state_num: u64,
    pub alice_balance: u64,
    pub bob_balance: u64,
    pub tx: Transaction,
    pub to_local_vout: Option<u32>,
    pub to_remote_vout: Option<u32>,
    pub to_local_revocation_owner: Hash384,
    pub to_local_owner: Hash384,
}

/// Complete post-quantum Lightning-style bidirectional payment channel on top of U-PoW L1 `v2`:
/// - On-chain funding locks funds in a canonical `2-of-2` ML-DSA-44 multisig output.
/// - Off-chain updates advance balances instantaneously with zero L1 transactions.
/// - Revoking an old state discloses its `RevocationSecret` to the counterparty, enabling
///   an immediate penalty sweep (`RevocableRevoke`) before the cheater's `csv_delay_blocks` expires.
pub struct LightningChannel {
    pub config: ChannelConfig,
    pub funding_policy: MultisigPolicy,
    pub funding_outpoint: OutPoint,
    pub funding_utxo: UtxoRecord,
    pub state_num: u64,
    pub alice_balance: u64,
    pub bob_balance: u64,
    pub alice_rev_secret: RevocationSecret,
    pub bob_rev_secret: RevocationSecret,
    pub latest_alice_commit: SignedCommitment,
    pub latest_bob_commit: SignedCommitment,
    /// Map from revoked `to_local` output `owner` commitment -> `(csv_delay, local_owner, revealed secret)`.
    pub revoked_alice_secrets: BTreeMap<Hash384, (u64, Hash384, RevocationSecret)>,
    pub revoked_bob_secrets: BTreeMap<Hash384, (u64, Hash384, RevocationSecret)>,
}

impl LightningChannel {
    fn build_commitment(
        config: &ChannelConfig,
        funding_policy: &MultisigPolicy,
        funding_outpoint: OutPoint,
        funding_utxo: &UtxoRecord,
        holder: ChannelSide,
        state_num: u64,
        alice_balance: u64,
        bob_balance: u64,
        peer_rev_owner: Hash384,
        alice_kp: &MlDsa44KeyPair,
        bob_kp: &MlDsa44KeyPair,
    ) -> Result<SignedCommitment, ConsensusError> {
        let (local_bal, remote_bal, local_owner, remote_owner) = match holder {
            ChannelSide::Alice => (
                alice_balance,
                bob_balance,
                config.alice_owner,
                config.bob_owner,
            ),
            ChannelSide::Bob => (
                bob_balance,
                alice_balance,
                config.bob_owner,
                config.alice_owner,
            ),
        };
        let to_local_script = revocable_delay_owner_commitment(
            &peer_rev_owner,
            &local_owner,
            config.csv_delay_blocks,
        );
        let mut outputs = Vec::with_capacity(2);
        let mut to_local_vout = None;
        let mut to_remote_vout = None;
        if local_bal > 0 {
            to_local_vout = Some(outputs.len() as u32);
            outputs.push(TxOutput {
                amount: local_bal,
                owner: to_local_script,
            });
        }
        if remote_bal > 0 {
            to_remote_vout = Some(outputs.len() as u32);
            outputs.push(TxOutput {
                amount: remote_bal,
                owner: remote_owner,
            });
        }
        let tx = funding_policy.build_spend_tx(
            config.chain_id,
            funding_outpoint,
            funding_utxo,
            &[alice_kp, bob_kp],
            outputs,
            config.commitment_fee,
            0,
        )?;
        Ok(SignedCommitment {
            holder,
            state_num,
            alice_balance,
            bob_balance,
            tx,
            to_local_vout,
            to_remote_vout,
            to_local_revocation_owner: peer_rev_owner,
            to_local_owner: local_owner,
        })
    }

    /// Opens a new channel by constructing a `2-of-2` funding TX and co-signing initial state-0 commitments.
    #[allow(clippy::too_many_arguments)]
    pub fn open(
        config: ChannelConfig,
        funding_input_op: OutPoint,
        funding_input_utxo: &UtxoRecord,
        funding_signer: &MlDsa44KeyPair,
        funding_tx_fee: u64,
        funding_created_height: u64,
        initial_alice_balance: u64,
        alice_kp: &MlDsa44KeyPair,
        bob_kp: &MlDsa44KeyPair,
    ) -> Result<(Self, Transaction), ConsensusError> {
        if config.alice_owner == config.bob_owner || config.csv_delay_blocks == 0 {
            return Err(ConsensusError::RevocableDelayVerificationFailed);
        }
        let net_capacity = config
            .capacity
            .checked_sub(config.commitment_fee)
            .ok_or(ConsensusError::AmountOverflow)?;
        if initial_alice_balance > net_capacity {
            return Err(ConsensusError::AmountOverflow);
        }
        let bob_balance = net_capacity - initial_alice_balance;
        let funding_policy = MultisigPolicy::new(2, vec![config.alice_owner, config.bob_owner])?;
        let funding_owner = funding_policy.owner();

        let change = funding_input_utxo
            .amount
            .checked_sub(config.capacity)
            .and_then(|v| v.checked_sub(funding_tx_fee))
            .ok_or(ConsensusError::AmountOverflow)?;
        let mut fund_outputs = vec![TxOutput {
            amount: config.capacity,
            owner: funding_owner,
        }];
        if change > 0 {
            fund_outputs.push(TxOutput {
                amount: change,
                owner: funding_signer.owner(),
            });
        }
        let (f_body, f_body_bytes) = mk_v2_body(
            config.chain_id,
            funding_input_op,
            fund_outputs,
            funding_tx_fee,
            0,
        )?;
        let f_msg = auth_message(&f_body_bytes, &input_rec(funding_input_utxo), 0);
        let f_sig = funding_signer
            .sign_pure(&f_msg.0)
            .map_err(|_| ConsensusError::InvalidSignature)?;
        let funding_tx = Transaction {
            body: f_body,
            witness: TxWitness::v2(vec![ExtendedAuthGroup::SingleSig {
                public_key: funding_signer.pk.0,
                signature: f_sig.0,
            }]),
        };
        let funding_txid = tx_id(&f_body_bytes);
        let funding_outpoint = OutPoint {
            txid: funding_txid,
            output_index: 0,
        };
        let funding_utxo = UtxoRecord {
            amount: config.capacity,
            owner: funding_owner,
            created_height: funding_created_height,
            is_coinbase: false,
        };

        let alice_rev_secret = RevocationSecret::generate()?;
        let bob_rev_secret = RevocationSecret::generate()?;

        let latest_alice_commit = Self::build_commitment(
            &config,
            &funding_policy,
            funding_outpoint,
            &funding_utxo,
            ChannelSide::Alice,
            0,
            initial_alice_balance,
            bob_balance,
            bob_rev_secret.owner(),
            alice_kp,
            bob_kp,
        )?;
        let latest_bob_commit = Self::build_commitment(
            &config,
            &funding_policy,
            funding_outpoint,
            &funding_utxo,
            ChannelSide::Bob,
            0,
            initial_alice_balance,
            bob_balance,
            alice_rev_secret.owner(),
            alice_kp,
            bob_kp,
        )?;

        Ok((
            Self {
                config,
                funding_policy,
                funding_outpoint,
                funding_utxo,
                state_num: 0,
                alice_balance: initial_alice_balance,
                bob_balance,
                alice_rev_secret,
                bob_rev_secret,
                latest_alice_commit,
                latest_bob_commit,
                revoked_alice_secrets: BTreeMap::new(),
                revoked_bob_secrets: BTreeMap::new(),
            },
            funding_tx,
        ))
    }

    /// Executes an instant off-chain L2 payment: co-signs state `N+1` and revokes state `N`.
    pub fn pay(
        &mut self,
        from: ChannelSide,
        amount: u64,
        alice_kp: &MlDsa44KeyPair,
        bob_kp: &MlDsa44KeyPair,
    ) -> Result<u64, ConsensusError> {
        let (new_a, new_b) = match from {
            ChannelSide::Alice => {
                let a = self
                    .alice_balance
                    .checked_sub(amount)
                    .ok_or(ConsensusError::AmountOverflow)?;
                (a, self.bob_balance.checked_add(amount).ok_or(ConsensusError::AmountOverflow)?)
            }
            ChannelSide::Bob => {
                let b = self
                    .bob_balance
                    .checked_sub(amount)
                    .ok_or(ConsensusError::AmountOverflow)?;
                (self.alice_balance.checked_add(amount).ok_or(ConsensusError::AmountOverflow)?, b)
            }
        };

        let next_state = self.state_num.checked_add(1).ok_or(ConsensusError::AmountOverflow)?;
        let next_alice_rev = RevocationSecret::generate()?;
        let next_bob_rev = RevocationSecret::generate()?;

        let next_alice_commit = Self::build_commitment(
            &self.config,
            &self.funding_policy,
            self.funding_outpoint,
            &self.funding_utxo,
            ChannelSide::Alice,
            next_state,
            new_a,
            new_b,
            next_bob_rev.owner(),
            alice_kp,
            bob_kp,
        )?;
        let next_bob_commit = Self::build_commitment(
            &self.config,
            &self.funding_policy,
            self.funding_outpoint,
            &self.funding_utxo,
            ChannelSide::Bob,
            next_state,
            new_a,
            new_b,
            next_alice_rev.owner(),
            alice_kp,
            bob_kp,
        )?;

        // Reveal previous state's revocation secrets to counterparties
        let old_alice_rev = std::mem::replace(&mut self.alice_rev_secret, next_alice_rev);
        let old_bob_rev = std::mem::replace(&mut self.bob_rev_secret, next_bob_rev);

        let old_bob_local_owner = revocable_delay_owner_commitment(
            &old_alice_rev.owner(),
            &self.config.bob_owner,
            self.config.csv_delay_blocks,
        );
        self.revoked_bob_secrets.insert(
            old_bob_local_owner,
            (
                self.config.csv_delay_blocks,
                self.config.bob_owner,
                old_alice_rev,
            ),
        );
        let old_alice_local_owner = revocable_delay_owner_commitment(
            &old_bob_rev.owner(),
            &self.config.alice_owner,
            self.config.csv_delay_blocks,
        );
        self.revoked_alice_secrets.insert(
            old_alice_local_owner,
            (
                self.config.csv_delay_blocks,
                self.config.alice_owner,
                old_bob_rev,
            ),
        );

        self.state_num = next_state;
        self.alice_balance = new_a;
        self.bob_balance = new_b;
        self.latest_alice_commit = next_alice_commit;
        self.latest_bob_commit = next_bob_commit;
        Ok(next_state)
    }

    /// Builds a single 1-tx mutual cooperative close paying final balances directly as `SingleSig`.
    pub fn cooperative_close(
        &self,
        alice_kp: &MlDsa44KeyPair,
        bob_kp: &MlDsa44KeyPair,
        close_fee: u64,
    ) -> Result<Transaction, ConsensusError> {
        let net = self
            .config
            .capacity
            .checked_sub(close_fee)
            .ok_or(ConsensusError::AmountOverflow)?;
        let fee_diff = self
            .alice_balance
            .saturating_add(self.bob_balance)
            .saturating_sub(net);
        let (mut a, mut b) = (self.alice_balance, self.bob_balance);
        if a + b > net {
            let take_a = (fee_diff / 2).min(a);
            a -= take_a;
            let rem = fee_diff - take_a;
            b = b.saturating_sub(rem);
            if a + b > net {
                a -= (a + b) - net;
            }
        } else if a + b < net {
            a += net - (a + b);
        }
        let mut outputs = Vec::with_capacity(2);
        if a > 0 {
            outputs.push(TxOutput {
                amount: a,
                owner: self.config.alice_owner,
            });
        }
        if b > 0 {
            outputs.push(TxOutput {
                amount: b,
                owner: self.config.bob_owner,
            });
        }
        self.funding_policy.build_spend_tx(
            self.config.chain_id,
            self.funding_outpoint,
            &self.funding_utxo,
            &[alice_kp, bob_kp],
            outputs,
            close_fee,
            0,
        )
    }

    /// Claims the holder's delayed `to_local` output from a broadcast commitment TX (requires `csv_delay_blocks`).
    pub fn claim_delayed_local(
        &self,
        commit: &SignedCommitment,
        commit_height: u64,
        local_kp: &MlDsa44KeyPair,
        dest_owner: Hash384,
        fee: u64,
    ) -> Result<Transaction, ConsensusError> {
        let vout = commit
            .to_local_vout
            .ok_or(ConsensusError::RevocableDelayVerificationFailed)?;
        let TxBody::Normal(ref nb) = commit.tx.body else {
            return Err(ConsensusError::RevocableDelayVerificationFailed);
        };
        let out = nb
            .outputs
            .get(vout as usize)
            .ok_or(ConsensusError::RevocableDelayVerificationFailed)?;
        let tid = tx_id(&commit.tx.body.encode().map_err(|e| ConsensusError::Codec(e.to_string()))?);
        let op = OutPoint {
            txid: tid,
            output_index: vout,
        };
        let utxo = UtxoRecord {
            amount: out.amount,
            owner: out.owner,
            created_height: commit_height,
            is_coinbase: false,
        };
        let payout = out
            .amount
            .checked_sub(fee)
            .ok_or(ConsensusError::AmountOverflow)?;
        let (body, body_bytes) = mk_v2_body(
            self.config.chain_id,
            op,
            vec![TxOutput {
                amount: payout,
                owner: dest_owner,
            }],
            fee,
            0,
        )?;
        let msg = auth_message(&body_bytes, &input_rec(&utxo), 0);
        let sig = local_kp
            .sign_pure(&msg.0)
            .map_err(|_| ConsensusError::InvalidSignature)?;
        Ok(Transaction {
            body,
            witness: TxWitness::v2(vec![ExtendedAuthGroup::RevocableDelayed {
                csv_delay_blocks: self.config.csv_delay_blocks,
                revocation_owner: commit.to_local_revocation_owner,
                public_key: local_kp.pk.0,
                signature: sig.0,
            }]),
        })
    }

    /// Scans a broadcast commitment TX for any revoked `to_local` output and immediately builds
    /// a justice/penalty sweep TX using the revealed revocation key (zero CSV delay!).
    pub fn build_penalty_justice_tx(
        &self,
        honest_side: ChannelSide,
        cheating_tx: &Transaction,
        commit_height: u64,
        dest_owner: Hash384,
        fee: u64,
    ) -> Result<Transaction, ConsensusError> {
        let TxBody::Normal(ref nb) = cheating_tx.body else {
            return Err(ConsensusError::RevocableDelayVerificationFailed);
        };
        let revoked_map = match honest_side {
            ChannelSide::Bob => &self.revoked_alice_secrets,
            ChannelSide::Alice => &self.revoked_bob_secrets,
        };
        let (vout, out, delay, local_owner, rev_secret) = nb
            .outputs
            .iter()
            .enumerate()
            .find_map(|(i, o)| {
                revoked_map
                    .get(&o.owner)
                    .map(|(d, loc, sec)| (i as u32, o, *d, *loc, sec))
            })
            .ok_or(ConsensusError::RevocableDelayVerificationFailed)?;
        let rev_kp = rev_secret.to_keypair()?;
        let tid = tx_id(
            &cheating_tx
                .body
                .encode()
                .map_err(|e| ConsensusError::Codec(e.to_string()))?,
        );
        let op = OutPoint {
            txid: tid,
            output_index: vout,
        };
        let utxo = UtxoRecord {
            amount: out.amount,
            owner: out.owner,
            created_height: commit_height,
            is_coinbase: false,
        };
        let payout = out
            .amount
            .checked_sub(fee)
            .ok_or(ConsensusError::AmountOverflow)?;
        let (body, body_bytes) = mk_v2_body(
            self.config.chain_id,
            op,
            vec![TxOutput {
                amount: payout,
                owner: dest_owner,
            }],
            fee,
            0,
        )?;
        let msg = auth_message(&body_bytes, &input_rec(&utxo), 0);
        let sig = rev_kp
            .sign_pure(&msg.0)
            .map_err(|_| ConsensusError::InvalidSignature)?;
        Ok(Transaction {
            body,
            witness: TxWitness::v2(vec![ExtendedAuthGroup::RevocableRevoke {
                csv_delay_blocks: delay,
                local_owner,
                public_key: rev_kp.pk.0,
                signature: sig.0,
            }]),
        })
    }
}

#[cfg(test)]
mod builder_tests {
    use super::*;

    #[test]
    fn malformed_output_returns_error_instead_of_panicking() {
        let result = mk_v2_body(
            Hash256([1; 32]),
            OutPoint { txid: Hash384::ZERO, output_index: 0 },
            vec![TxOutput { owner: Hash384::ZERO, amount: 0 }],
            0,
            0,
        );
        assert!(matches!(result, Err(ConsensusError::ZeroValueOutput)));
        let oversized = mk_v2_body(
            Hash256([1; 32]),
            OutPoint { txid: Hash384::ZERO, output_index: 0 },
            vec![TxOutput { owner: Hash384::ZERO, amount: 1 }; upow_primitives::MAX_TX_ITEMS + 1],
            0,
            0,
        );
        assert!(matches!(oversized, Err(ConsensusError::Codec(_))));
    }
}
