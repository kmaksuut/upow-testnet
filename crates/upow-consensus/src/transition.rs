//! Single shared consensus state-transition engine for BOTH in-memory (`RefChainState`)
//! and durable disk (`SqliteChainStore`) backends.
//!
//! Guarantees:
//! - Structural validation runs via `upow_primitives::validate_block_structure` (typed/wire parity).
//! - Production block application REQUIRES an opaque `VerifiedHeaderToken` from `upow-pow`.
//! - No mutation occurs during planning (`plan_block_transition` uses a bounded single-block overlay).
//! - `BlockUndo` binds exact applied block ID/height/parent/timestamp, evicted MTP entry, and a
//!   cryptographic SHA3-384 integrity checksum.

use std::collections::{BTreeMap, BTreeSet};

use thiserror::Error;
use upow_crypto::{
    auth_message, block_id, hashlock_digest, htlc_owner_commitment, multisig_owner_commitment,
    owner_commitment, revocable_delay_owner_commitment, sha3_384, timelock_owner_commitment,
    tx_id, tx_merkle_root, verify_mldsa44_cached, witness_id, witness_merkle_root, InputRecord,
    MlDsa44PublicKey, MlDsa44Signature,
};
use upow_pow::VerifiedHeaderToken;
use upow_primitives::{
    validate_block_structure, Block, BlockHeader, ByteWriter, ExtendedAuthGroup, Hash256, Hash384,
    Target256, TxBody, ACTIVE_CHAIN_ID_BYTES, COINBASE_MATURITY, DAA_HALF_LIFE_SECS,
    DAA_MAX_MTP_STEP_SECS, LOCK_MODE_ABSOLUTE_HEIGHT, LOCK_MODE_RELATIVE_HEIGHT, MAX_AMOUNT,
    MAX_BLOCK_BYTES, MTP_WINDOW, NETWORK_NAME, OutPoint, PROTOCOL_VERSION, PUBLIC_TESTNET,
    TX_VERSION_V2, U512,
};

use crate::difficulty::{
    advance_daa_clock, expected_legacy_asert_target, expected_next_target_daa03, median_time_past,
    DaaClockState,
};
use crate::genesis::pilot_genesis_block;
use crate::monetary::block_subsidy;

const UNDO_CHECKSUM_DOMAIN: &[u8] = b"UPOW-UNDO-v2";

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum ConsensusError {
    #[error("miner fee below required minimum of {0} uni")]
    FeeTooLow(u64),
    #[error("experimental channel witnesses are disabled on public testnet")]
    ExperimentalWitness,
    #[error("wrong chain id")]
    WrongChainId,
    #[error("unsupported version {0}")]
    WrongVersion(u16),
    #[error("parent mismatch")]
    ParentMismatch,
    #[error("height mismatch (expected {expected}, got {got})")]
    HeightMismatch { expected: u64, got: u64 },
    #[error("timestamp {ts} not strictly greater than MTP {mtp}")]
    TimestampTooOld { ts: u64, mtp: u64 },
    #[error("target mismatch")]
    TargetMismatch,
    #[error("invalid PoW or header token mismatch")]
    InvalidPow,
    #[error("block byte size exceeded: {0}")]
    BlockTooLarge(usize),
    #[error("block limit exceeded: {0}")]
    BlockLimitExceeded(&'static str),
    #[error("missing coinbase at index 0")]
    MissingCoinbase,
    #[error("extra coinbase found at index {0}")]
    ExtraCoinbase(usize),
    #[error("coinbase witness must be empty")]
    NonEmptyCoinbaseWitness,
    #[error("coinbase metadata mismatch")]
    CoinbaseMetaMismatch,
    #[error("coinbase reward mismatch (expected sub={expected_sub} fee={expected_fee}, got sub={got_sub} fee={got_fee})")]
    CoinbaseRewardMismatch {
        expected_sub: u64,
        expected_fee: u64,
        got_sub: u64,
        got_fee: u64,
    },
    #[error("coinbase output mismatch")]
    CoinbaseOutputMismatch,
    #[error("tx_root mismatch")]
    TxRootMismatch,
    #[error("witness_root mismatch")]
    WitnessRootMismatch,
    #[error("duplicate transaction ID in block")]
    DuplicateTxId,
    #[error("duplicate input outpoint")]
    DuplicateInput,
    #[error("missing input UTXO")]
    MissingInput,
    #[error("immature coinbase spend (created={created}, spend_height={height})")]
    ImmatureCoinbase { created: u64, height: u64 },
    #[error("zero-value output forbidden")]
    ZeroValueOutput,
    #[error("amount or height overflow")]
    AmountOverflow,
    #[error("value conservation violated (in={in_sum}, out={out_sum})")]
    ValueConservation { in_sum: u128, out_sum: u128 },
    #[error("auth group count invalid")]
    InvalidAuthGroups,
    #[error("auth group owners not strictly ascending unique")]
    AuthGroupsNotSorted,
    #[error("unused auth group {0}")]
    UnusedAuthGroup(usize),
    #[error("invalid auth group index {0}")]
    InvalidAuthGroupIndex(u16),
    #[error("input owner does not match auth group owner")]
    OwnerMismatch,
    #[error("invalid ML-DSA-44 public key or signature")]
    InvalidSignature,
    #[error("outpoint overwrite collision")]
    OutPointOverwrite,
    #[error("codec error: {0}")]
    Codec(String),
    #[error("genesis mismatch")]
    GenesisMismatch,
    #[error("cannot undo genesis")]
    CannotUndoGenesis,
    #[error("undo block mismatch (tip does not match applied block)")]
    UndoBlockMismatch,
    #[error("undo integrity checksum mismatch")]
    UndoChecksumMismatch,
    #[error("undo precondition violated: {0}")]
    UndoPreconditionFailed(&'static str),
    #[error("reorg rejected: candidate branch does not beat active tip")]
    ForkChoiceRejected,
    #[error("reorg rejected: empty new branch")]
    EmptyReorgBranch,
    #[error("state read error: {0}")]
    StateRead(String),
    #[error("empty MTP timestamp window")]
    EmptyMtpWindow,
    #[error("invalid state fingerprint input: {0}")]
    InvalidFingerprintInput(&'static str),
    #[error("mempool policy rejection: {0}")]
    MempoolPolicy(&'static str),
    #[error("timelock height not reached (required={required}, current={current})")]
    TimelockNotReached { required: u64, current: u64 },
    #[error("relative timelock not reached (required={required}, age={age})")]
    RelativeTimelockNotReached { required: u64, age: u64 },
    #[error("multisig k-of-n verification failed")]
    MultisigVerificationFailed,
    #[error("HTLC atomic swap verification failed")]
    HtlcVerificationFailed,
    #[error("revocable delay contract verification failed")]
    RevocableDelayVerificationFailed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChainManifest {
    pub network_name: &'static str,
    pub chain_id: Hash256,
    pub genesis_id: Hash384,
    pub genesis_timestamp: u64,
    pub pow_limit: Target256,
    pub base_target: Target256,
    pub uses_daa03: bool,
    pub daa_half_life_secs: i128,
    pub daa_max_mtp_step_secs: u64,
}

impl ChainManifest {
    pub fn active_network() -> Self {
        let g = pilot_genesis_block();
        let gid = block_id(&g.header.encode());
        Self {
            network_name: NETWORK_NAME,
            chain_id: Hash256(ACTIVE_CHAIN_ID_BYTES),
            genesis_id: gid,
            genesis_timestamp: g.header.timestamp,
            pow_limit: Target256::POW_LIMIT,
            base_target: if PUBLIC_TESTNET {
                Target256::DAA_BASE_TARGET
            } else {
                Target256::POW_LIMIT
            },
            uses_daa03: PUBLIC_TESTNET,
            daa_half_life_secs: DAA_HALF_LIFE_SECS,
            daa_max_mtp_step_secs: DAA_MAX_MTP_STEP_SECS,
        }
    }

    pub fn expected_next_target(&self, next_height: u64, parent_tip: &TipInfo) -> Target256 {
        if self.uses_daa03 {
            expected_next_target_daa03(
                next_height,
                parent_tip.daa_clock,
                self.base_target,
                self.pow_limit,
                self.daa_half_life_secs,
            )
        } else {
            expected_legacy_asert_target(
                next_height,
                parent_tip.height,
                parent_tip.timestamp,
                self.genesis_timestamp,
                self.pow_limit,
            )
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UtxoRecord {
    pub amount: u64,
    pub owner: Hash384,
    pub created_height: u64,
    pub is_coinbase: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TipInfo {
    pub block_id: Hash384,
    pub height: u64,
    pub timestamp: u64,
    pub work: U512,
    pub daa_clock: DaaClockState,
}

/// Exact deterministic fork choice: higher cumulative work wins; tie-break = smaller `BlockID`.
pub fn is_better_tip(cand: &TipInfo, cur: &TipInfo) -> bool {
    cand.work > cur.work || (cand.work == cur.work && cand.block_id.0 < cur.block_id.0)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TxUndo {
    pub spent: Vec<(OutPoint, UtxoRecord)>,
    pub created: Vec<OutPoint>,
}

/// Validated, checksum-bound undo record for a single applied block (P0-04 / DAA-03 / u128).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlockUndo {
    applied_block_id: Hash384,
    applied_height: u64,
    applied_parent_id: Hash384,
    applied_timestamp: u64,
    prev_tip: TipInfo,
    prev_minted: u128,
    prev_burned: u128,
    evicted_mtp_timestamp: Option<u64>,
    tx_undos: Vec<TxUndo>,
    checksum: Hash384,
}

impl BlockUndo {
    #[allow(clippy::too_many_arguments)]
    pub fn from_verified_parts(
        applied_block_id: Hash384,
        applied_height: u64,
        applied_parent_id: Hash384,
        applied_timestamp: u64,
        prev_tip: TipInfo,
        prev_minted: u128,
        prev_burned: u128,
        evicted_mtp_timestamp: Option<u64>,
        tx_undos: Vec<TxUndo>,
        expected_checksum: Option<Hash384>,
    ) -> Result<Self, ConsensusError> {
        let computed = compute_undo_checksum(
            &applied_block_id,
            applied_height,
            &applied_parent_id,
            applied_timestamp,
            &prev_tip,
            prev_minted,
            prev_burned,
            evicted_mtp_timestamp,
            &tx_undos,
        );
        if let Some(exp) = expected_checksum {
            if exp != computed {
                return Err(ConsensusError::UndoChecksumMismatch);
            }
        }
        Ok(Self {
            applied_block_id,
            applied_height,
            applied_parent_id,
            applied_timestamp,
            prev_tip,
            prev_minted,
            prev_burned,
            evicted_mtp_timestamp,
            tx_undos,
            checksum: computed,
        })
    }

    pub fn verify_checksum(&self) -> Result<(), ConsensusError> {
        let computed = compute_undo_checksum(
            &self.applied_block_id,
            self.applied_height,
            &self.applied_parent_id,
            self.applied_timestamp,
            &self.prev_tip,
            self.prev_minted,
            self.prev_burned,
            self.evicted_mtp_timestamp,
            &self.tx_undos,
        );
        if self.checksum != computed {
            return Err(ConsensusError::UndoChecksumMismatch);
        }
        Ok(())
    }

    pub fn applied_block_id(&self) -> Hash384 {
        self.applied_block_id
    }
    pub fn applied_height(&self) -> u64 {
        self.applied_height
    }
    pub fn applied_parent_id(&self) -> Hash384 {
        self.applied_parent_id
    }
    pub fn applied_timestamp(&self) -> u64 {
        self.applied_timestamp
    }
    pub fn prev_tip(&self) -> &TipInfo {
        &self.prev_tip
    }
    pub fn prev_minted(&self) -> u128 {
        self.prev_minted
    }
    pub fn prev_burned(&self) -> u128 {
        self.prev_burned
    }
    pub fn evicted_mtp_timestamp(&self) -> Option<u64> {
        self.evicted_mtp_timestamp
    }
    pub fn tx_undos(&self) -> &[TxUndo] {
        &self.tx_undos
    }
    pub fn checksum(&self) -> Hash384 {
        self.checksum
    }
}

#[allow(clippy::too_many_arguments)]
fn compute_undo_checksum(
    applied_block_id: &Hash384,
    applied_height: u64,
    applied_parent_id: &Hash384,
    applied_timestamp: u64,
    prev_tip: &TipInfo,
    prev_minted: u128,
    prev_burned: u128,
    evicted_mtp_timestamp: Option<u64>,
    tx_undos: &[TxUndo],
) -> Hash384 {
    let mut w = ByteWriter::new();
    w.write_bytes(UNDO_CHECKSUM_DOMAIN);
    w.write_bytes(&applied_block_id.0);
    w.write_u64_le(applied_height);
    w.write_bytes(&applied_parent_id.0);
    w.write_u64_le(applied_timestamp);
    w.write_bytes(&prev_tip.block_id.0);
    w.write_u64_le(prev_tip.height);
    w.write_u64_le(prev_tip.timestamp);
    w.write_bytes(&prev_tip.work.to_be_bytes_64());
    w.write_u64_le(prev_tip.daa_clock.elapsed_secs);
    w.write_u64_le(prev_tip.daa_clock.mtp_secs);
    w.write_bytes(&prev_minted.to_le_bytes());
    w.write_bytes(&prev_burned.to_le_bytes());
    match evicted_mtp_timestamp {
        None => w.write_u8(0),
        Some(ts) => {
            w.write_u8(1);
            w.write_u64_le(ts);
        }
    }
    w.write_u64_le(tx_undos.len() as u64);
    for tu in tx_undos {
        w.write_u64_le(tu.spent.len() as u64);
        for (op, rec) in &tu.spent {
            op.encode(&mut w);
            w.write_u64_le(rec.amount);
            w.write_bytes(&rec.owner.0);
            w.write_u64_le(rec.created_height);
            w.write_u8(u8::from(rec.is_coinbase));
        }
        w.write_u64_le(tu.created.len() as u64);
        for op in &tu.created {
            op.encode(&mut w);
        }
    }
    sha3_384(&w.into_vec())
}

/// Read-only view of chain state for planning transitions & undo validation.
/// All storage-backed reads are fallible so IO/corruption never panics (A-07).
pub trait ChainReadView {
    fn manifest(&self) -> &ChainManifest;
    fn tip(&self) -> &TipInfo;
    fn recent_timestamps(&self) -> Result<Vec<u64>, ConsensusError>;
    fn total_minted(&self) -> u128;
    fn total_burned(&self) -> u128;
    fn get_utxo(&self, op: &OutPoint) -> Result<Option<UtxoRecord>, ConsensusError>;

    /// Recent mined block timestamps (up to `MTP_WINDOW`), strictly excluding genesis (height 0).
    fn recent_mined_timestamps(&self) -> Result<Vec<u64>, ConsensusError> {
        let all = self.recent_timestamps()?;
        let tip_h = self.tip().height;
        if tip_h == 0 {
            return Ok(Vec::new());
        }
        if tip_h < MTP_WINDOW as u64 && all.len() > tip_h as usize {
            Ok(all[all.len() - tip_h as usize..].to_vec())
        } else {
            Ok(all)
        }
    }
}

/// Result of validating a single normal transaction against a read-only UTXO view/overlay.
/// Shared identically between consensus block validation and `upow-mempool`.
#[derive(Clone, Debug)]
pub struct ValidatedNormalTx {
    pub txid: Hash384,
    pub witness_id: Hash384,
    pub fee: u64,
    pub burn: u64,
    pub spent: Vec<(OutPoint, UtxoRecord)>,
    pub created: Vec<(OutPoint, UtxoRecord)>,
}

/// Pure, allocation-bounded normal-transaction validator shared by block apply & mempool.
pub fn validate_normal_tx_against_view(
    view: &dyn ChainReadView,
    tx: &upow_primitives::Transaction,
    spend_height: u64,
) -> Result<ValidatedNormalTx, ConsensusError> {
    let mut overlay = BlockUtxoOverlay::new(view);
    validate_normal_tx_with_overlay(&mut overlay, view.manifest().chain_id, tx, spend_height)
}

pub(crate) fn validate_normal_tx_with_overlay(
    overlay: &mut BlockUtxoOverlay<'_>,
    expected_chain_id: Hash256,
    tx: &upow_primitives::Transaction,
    spend_height: u64,
) -> Result<ValidatedNormalTx, ConsensusError> {
    let framed_len = upow_primitives::validate_transaction_structure(tx)
        .map_err(|e| ConsensusError::Codec(e.to_string()))?;
    let TxBody::Normal(nb) = &tx.body else {
        return Err(ConsensusError::ExtraCoinbase(1));
    };
    if (nb.version != PROTOCOL_VERSION && nb.version != TX_VERSION_V2)
        || nb.chain_id != expected_chain_id
    {
        return Err(ConsensusError::WrongChainId);
    }
    if upow_primitives::PUBLIC_TESTNET && expected_chain_id.0 == ACTIVE_CHAIN_ID_BYTES {
        let minimum = upow_primitives::minimum_fee(framed_len);
        if nb.fee < minimum {
            return Err(ConsensusError::FeeTooLow(minimum));
        }
        // RevocableDelay witnesses are enabled on UPOW-TESTNET-2 for genuine bilateral L2 channels.
    }
    let body_bytes = tx
        .body
        .encode()
        .map_err(|e| ConsensusError::Codec(e.to_string()))?;
    let wit_bytes = tx
        .witness
        .encode_for_body(&tx.body)
        .map_err(|e| ConsensusError::Codec(e.to_string()))?;
    let tid = tx_id(&body_bytes);
    let wid = witness_id(&body_bytes, &wit_bytes);

    let is_v2 = nb.version == TX_VERSION_V2;
    let n_groups = if is_v2 {
        tx.witness.extended.len()
    } else {
        tx.witness.groups.len()
    };
    if n_groups == 0 || n_groups > nb.inputs.len() {
        return Err(ConsensusError::InvalidAuthGroups);
    }

    enum VerifiedGroupKeys {
        Single(MlDsa44PublicKey, MlDsa44Signature),
        Multi(Vec<(MlDsa44PublicKey, MlDsa44Signature)>),
    }

    let mut group_owners = Vec::with_capacity(n_groups);
    let mut group_keys: Vec<VerifiedGroupKeys> = Vec::with_capacity(n_groups);
    let mut prev_owner: Option<Hash384> = None;

    if is_v2 {
        for g in &tx.witness.extended {
            let (owner, keys) = match g {
                ExtendedAuthGroup::SingleSig {
                    public_key,
                    signature,
                } => {
                    let pk = MlDsa44PublicKey::from_raw(*public_key)
                        .map_err(|_| ConsensusError::InvalidSignature)?;
                    (
                        owner_commitment(&pk.0),
                        VerifiedGroupKeys::Single(pk, MlDsa44Signature(*signature)),
                    )
                }
                ExtendedAuthGroup::Timelock {
                    lock_mode,
                    lock_blocks,
                    public_key,
                    signature,
                } => {
                    let pk = MlDsa44PublicKey::from_raw(*public_key)
                        .map_err(|_| ConsensusError::InvalidSignature)?;
                    let inner = owner_commitment(&pk.0);
                    (
                        timelock_owner_commitment(*lock_mode, *lock_blocks, &inner),
                        VerifiedGroupKeys::Single(pk, MlDsa44Signature(*signature)),
                    )
                }
                ExtendedAuthGroup::Multisig {
                    threshold,
                    member_owners,
                    signatures,
                } => {
                    let mut pairs = Vec::with_capacity(signatures.len());
                    for entry in signatures {
                        let pk = MlDsa44PublicKey::from_raw(entry.public_key)
                            .map_err(|_| ConsensusError::MultisigVerificationFailed)?;
                        let derived = owner_commitment(&pk.0);
                        let expected = member_owners
                            .get(usize::from(entry.signer_index))
                            .ok_or(ConsensusError::MultisigVerificationFailed)?;
                        if derived != *expected {
                            return Err(ConsensusError::MultisigVerificationFailed);
                        }
                        pairs.push((pk, MlDsa44Signature(entry.signature)));
                    }
                    (
                        multisig_owner_commitment(*threshold, member_owners),
                        VerifiedGroupKeys::Multi(pairs),
                    )
                }
                ExtendedAuthGroup::HtlcClaim {
                    hash_alg,
                    lock_mode,
                    refund_lock_blocks,
                    preimage,
                    refund_owner,
                    public_key,
                    signature,
                } => {
                    let hashlock = hashlock_digest(*hash_alg, preimage)
                        .ok_or(ConsensusError::HtlcVerificationFailed)?;
                    let pk = MlDsa44PublicKey::from_raw(*public_key)
                        .map_err(|_| ConsensusError::InvalidSignature)?;
                    let recipient = owner_commitment(&pk.0);
                    (
                        htlc_owner_commitment(
                            *hash_alg,
                            &hashlock,
                            &recipient,
                            refund_owner,
                            *lock_mode,
                            *refund_lock_blocks,
                        ),
                        VerifiedGroupKeys::Single(pk, MlDsa44Signature(*signature)),
                    )
                }
                ExtendedAuthGroup::HtlcRefund {
                    hash_alg,
                    lock_mode,
                    refund_lock_blocks,
                    hashlock,
                    recipient_owner,
                    public_key,
                    signature,
                } => {
                    let pk = MlDsa44PublicKey::from_raw(*public_key)
                        .map_err(|_| ConsensusError::InvalidSignature)?;
                    let refund_owner = owner_commitment(&pk.0);
                    (
                        htlc_owner_commitment(
                            *hash_alg,
                            hashlock,
                            recipient_owner,
                            &refund_owner,
                            *lock_mode,
                            *refund_lock_blocks,
                        ),
                        VerifiedGroupKeys::Single(pk, MlDsa44Signature(*signature)),
                    )
                }
                ExtendedAuthGroup::RevocableRevoke {
                    csv_delay_blocks,
                    local_owner,
                    public_key,
                    signature,
                } => {
                    let pk = MlDsa44PublicKey::from_raw(*public_key)
                        .map_err(|_| ConsensusError::InvalidSignature)?;
                    let revocation_owner = owner_commitment(&pk.0);
                    if revocation_owner == *local_owner {
                        return Err(ConsensusError::RevocableDelayVerificationFailed);
                    }
                    (
                        revocable_delay_owner_commitment(
                            &revocation_owner,
                            local_owner,
                            *csv_delay_blocks,
                        ),
                        VerifiedGroupKeys::Single(pk, MlDsa44Signature(*signature)),
                    )
                }
                ExtendedAuthGroup::RevocableDelayed {
                    csv_delay_blocks,
                    revocation_owner,
                    public_key,
                    signature,
                } => {
                    let pk = MlDsa44PublicKey::from_raw(*public_key)
                        .map_err(|_| ConsensusError::InvalidSignature)?;
                    let local_owner = owner_commitment(&pk.0);
                    if *revocation_owner == local_owner {
                        return Err(ConsensusError::RevocableDelayVerificationFailed);
                    }
                    (
                        revocable_delay_owner_commitment(
                            revocation_owner,
                            &local_owner,
                            *csv_delay_blocks,
                        ),
                        VerifiedGroupKeys::Single(pk, MlDsa44Signature(*signature)),
                    )
                }
            };
            if let Some(po) = prev_owner {
                if owner.0 <= po.0 {
                    return Err(ConsensusError::AuthGroupsNotSorted);
                }
            }
            prev_owner = Some(owner);
            group_owners.push(owner);
            group_keys.push(keys);
        }
    } else {
        for g in &tx.witness.groups {
            let pk = MlDsa44PublicKey::from_raw(g.public_key)
                .map_err(|_| ConsensusError::InvalidSignature)?;
            let owner = owner_commitment(&pk.0);
            if let Some(po) = prev_owner {
                if owner.0 <= po.0 {
                    return Err(ConsensusError::AuthGroupsNotSorted);
                }
            }
            prev_owner = Some(owner);
            group_owners.push(owner);
            group_keys.push(VerifiedGroupKeys::Single(pk, MlDsa44Signature(g.signature)));
        }
    }

    let mut seen_inputs = BTreeSet::new();
    let mut used_groups = vec![false; n_groups];
    let mut input_records = Vec::with_capacity(nb.inputs.len());
    let mut spent_entries = Vec::with_capacity(nb.inputs.len());
    let mut in_sum: u128 = 0;

    for inp in &nb.inputs {
        if !seen_inputs.insert(inp.outpoint) {
            return Err(ConsensusError::DuplicateInput);
        }
        let gi = usize::from(inp.auth_group_index);
        if gi >= n_groups {
            return Err(ConsensusError::InvalidAuthGroupIndex(inp.auth_group_index));
        }
        used_groups[gi] = true;
        let rec = overlay
            .get(&inp.outpoint)?
            .ok_or(ConsensusError::MissingInput)?;
        if rec.is_coinbase {
            let age = spend_height.checked_sub(rec.created_height).ok_or(
                ConsensusError::ImmatureCoinbase {
                    created: rec.created_height,
                    height: spend_height,
                },
            )?;
            if age < COINBASE_MATURITY {
                return Err(ConsensusError::ImmatureCoinbase {
                    created: rec.created_height,
                    height: spend_height,
                });
            }
        }
        if rec.owner != group_owners[gi] {
            return Err(ConsensusError::OwnerMismatch);
        }
        if is_v2 {
            match &tx.witness.extended[gi] {
                ExtendedAuthGroup::Timelock {
                    lock_mode,
                    lock_blocks,
                    ..
                }
                | ExtendedAuthGroup::HtlcRefund {
                    lock_mode,
                    refund_lock_blocks: lock_blocks,
                    ..
                } => match *lock_mode {
                    LOCK_MODE_ABSOLUTE_HEIGHT => {
                        if spend_height < *lock_blocks {
                            return Err(ConsensusError::TimelockNotReached {
                                required: *lock_blocks,
                                current: spend_height,
                            });
                        }
                    }
                    LOCK_MODE_RELATIVE_HEIGHT => {
                        let age = spend_height.saturating_sub(rec.created_height);
                        if spend_height < rec.created_height || age < *lock_blocks {
                            return Err(ConsensusError::RelativeTimelockNotReached {
                                required: *lock_blocks,
                                age,
                            });
                        }
                    }
                    _ => return Err(ConsensusError::Codec("invalid lock mode".into())),
                },
                ExtendedAuthGroup::RevocableDelayed {
                    csv_delay_blocks, ..
                } => {
                    let age = spend_height.saturating_sub(rec.created_height);
                    if spend_height < rec.created_height || age < *csv_delay_blocks {
                        return Err(ConsensusError::RelativeTimelockNotReached {
                            required: *csv_delay_blocks,
                            age,
                        });
                    }
                }
                ExtendedAuthGroup::SingleSig { .. }
                | ExtendedAuthGroup::Multisig { .. }
                | ExtendedAuthGroup::HtlcClaim { .. }
                | ExtendedAuthGroup::RevocableRevoke { .. } => {}
            }
        }
        in_sum = in_sum
            .checked_add(u128::from(rec.amount))
            .ok_or(ConsensusError::AmountOverflow)?;
        if in_sum > u128::from(MAX_AMOUNT) {
            return Err(ConsensusError::AmountOverflow);
        }
        input_records.push(InputRecord {
            amount: rec.amount,
            owner: rec.owner,
            created_height: rec.created_height,
            is_coinbase: rec.is_coinbase,
        });
        spent_entries.push((inp.outpoint, rec));
    }

    if let Some(unused_idx) = used_groups.iter().position(|&u| !u) {
        return Err(ConsensusError::UnusedAuthGroup(unused_idx));
    }

    let mut sig_ctx = [0u8; 34];
    sig_ctx[..2].copy_from_slice(&nb.version.to_le_bytes());
    sig_ctx[2..34].copy_from_slice(&expected_chain_id.0);
    for (gi, keys) in group_keys.iter().enumerate() {
        let gi_u16 = u16::try_from(gi).map_err(|_| ConsensusError::InvalidAuthGroups)?;
        let msg_g = auth_message(&body_bytes, &input_records, gi_u16);
        match keys {
            VerifiedGroupKeys::Single(pk, sig) => {
                if !verify_mldsa44_cached(&sig_ctx, pk, &msg_g.0, sig) {
                    return Err(ConsensusError::InvalidSignature);
                }
            }
            VerifiedGroupKeys::Multi(pairs) => {
                for (pk, sig) in pairs {
                    if !verify_mldsa44_cached(&sig_ctx, pk, &msg_g.0, sig) {
                        return Err(ConsensusError::MultisigVerificationFailed);
                    }
                }
            }
        }
    }

    let mut out_sum: u128 = 0;
    let mut created = Vec::with_capacity(nb.outputs.len());
    for (oi, out) in nb.outputs.iter().enumerate() {
        if out.amount == 0 {
            return Err(ConsensusError::ZeroValueOutput);
        }
        out_sum = out_sum
            .checked_add(u128::from(out.amount))
            .ok_or(ConsensusError::AmountOverflow)?;
        let oi_u32 = u32::try_from(oi).map_err(|_| ConsensusError::AmountOverflow)?;
        created.push((
            OutPoint {
                txid: tid,
                output_index: oi_u32,
            },
            UtxoRecord {
                amount: out.amount,
                owner: out.owner,
                created_height: spend_height,
                is_coinbase: false,
            },
        ));
    }
    let total_out = out_sum
        .checked_add(u128::from(nb.fee))
        .and_then(|v| v.checked_add(u128::from(nb.burn)))
        .ok_or(ConsensusError::AmountOverflow)?;
    if total_out > u128::from(MAX_AMOUNT) || in_sum != total_out {
        return Err(ConsensusError::ValueConservation {
            in_sum,
            out_sum: total_out,
        });
    }

    Ok(ValidatedNormalTx {
        txid: tid,
        witness_id: wid,
        fee: nb.fee,
        burn: nb.burn,
        spent: spent_entries,
        created,
    })
}

/// Read-only single-block overlay preventing ANY mutation of base state during validation.
pub struct BlockUtxoOverlay<'a> {
    base: &'a dyn ChainReadView,
    /// `Some(rec)` = created/present in overlay; `None` = spent from base in overlay.
    changes: BTreeMap<OutPoint, Option<UtxoRecord>>,
}

impl<'a> BlockUtxoOverlay<'a> {
    pub fn new(base: &'a dyn ChainReadView) -> Self {
        Self {
            base,
            changes: BTreeMap::new(),
        }
    }

    pub fn get(&self, op: &OutPoint) -> Result<Option<UtxoRecord>, ConsensusError> {
        if let Some(entry) = self.changes.get(op) {
            return Ok(entry.clone());
        }
        self.base.get_utxo(op)
    }

    pub fn spend(&mut self, op: OutPoint) {
        self.changes.insert(op, None);
    }

    pub fn insert(&mut self, op: OutPoint, rec: UtxoRecord) -> Result<(), ConsensusError> {
        if self.get(&op)?.is_some() {
            return Err(ConsensusError::OutPointOverwrite);
        }
        self.changes.insert(op, Some(rec));
        Ok(())
    }
}

/// Completely validated, ready-to-commit state transition delta.
#[derive(Clone, Debug)]
pub struct ValidatedBlockDelta {
    pub block_id: Hash384,
    pub header: BlockHeader,
    pub raw_block_bytes: Vec<u8>,
    pub prev_tip: TipInfo,
    pub new_tip: TipInfo,
    pub new_minted: u128,
    pub new_burned: u128,
    pub evicted_mtp_timestamp: Option<u64>,
    /// Net delta to apply directly to base UTXO set/table (handles same-block create->spend!).
    pub net_deleted_from_base: Vec<OutPoint>,
    pub net_inserted_to_base: Vec<(OutPoint, UtxoRecord)>,
    pub undo: BlockUndo,
}

/// Output of cheap pre-PoW validation checks.
pub type PrecheckOutput = (Vec<u8>, Target256, Vec<Hash384>, Vec<Hash384>);

/// Performs cheap structural, header, metadata, and Merkle checks BEFORE expensive PoW.
pub fn precheck_block_before_pow(
    view: &dyn ChainReadView,
    block: &Block,
) -> Result<PrecheckOutput, ConsensusError> {
    let manifest = view.manifest();
    let tip = view.tip();
    let hdr = &block.header;

    if hdr.version != PROTOCOL_VERSION {
        return Err(ConsensusError::WrongVersion(hdr.version));
    }
    if hdr.chain_id != manifest.chain_id {
        return Err(ConsensusError::WrongChainId);
    }
    if hdr.parent_id != tip.block_id {
        return Err(ConsensusError::ParentMismatch);
    }
    let expected_h = tip
        .height
        .checked_add(1)
        .ok_or(ConsensusError::AmountOverflow)?;
    if hdr.height != expected_h {
        return Err(ConsensusError::HeightMismatch {
            expected: expected_h,
            got: hdr.height,
        });
    }
    let recent = view.recent_timestamps()?;
    let mtp = median_time_past(&recent)?;
    if hdr.timestamp <= mtp {
        return Err(ConsensusError::TimestampTooOld {
            ts: hdr.timestamp,
            mtp,
        });
    }
    let exp_target = manifest.expected_next_target(expected_h, tip);
    if hdr.target != exp_target || !exp_target.is_valid_within(&manifest.pow_limit) {
        return Err(ConsensusError::TargetMismatch);
    }

    // Shared structural validation (identical rules as wire codec — P0-03!)
    let _totals = validate_block_structure(block).map_err(|e| match e {
        upow_primitives::CodecError::NonEmptyCoinbaseWitness(_) => {
            ConsensusError::NonEmptyCoinbaseWitness
        }
        upow_primitives::CodecError::BlockTooLarge { len, .. } => {
            ConsensusError::BlockTooLarge(len)
        }
        upow_primitives::CodecError::BlockCapExceeded { field, .. } => {
            ConsensusError::BlockLimitExceeded(field)
        }
        other => ConsensusError::Codec(other.to_string()),
    })?;

    if block.transactions.is_empty() {
        return Err(ConsensusError::MissingCoinbase);
    }

    let raw_block_bytes = block
        .encode()
        .map_err(|e| ConsensusError::Codec(e.to_string()))?;
    if raw_block_bytes.len() > MAX_BLOCK_BYTES {
        return Err(ConsensusError::BlockTooLarge(raw_block_bytes.len()));
    }

    let mut tx_ids = Vec::with_capacity(block.transactions.len());
    let mut wit_ids = Vec::with_capacity(block.transactions.len());
    let mut seen_txids = BTreeSet::new();

    for (idx, tx) in block.transactions.iter().enumerate() {
        let body_bytes = tx
            .body
            .encode()
            .map_err(|e| ConsensusError::Codec(e.to_string()))?;
        let wit_bytes = tx
            .witness
            .encode_for_body(&tx.body)
            .map_err(|e| match e {
                upow_primitives::CodecError::NonEmptyCoinbaseWitness(_) => {
                    ConsensusError::NonEmptyCoinbaseWitness
                }
                other => ConsensusError::Codec(other.to_string()),
            })?;
        let tid = tx_id(&body_bytes);
        let wid = witness_id(&body_bytes, &wit_bytes);
        if !seen_txids.insert(tid) {
            return Err(ConsensusError::DuplicateTxId);
        }
        tx_ids.push(tid);
        wit_ids.push(wid);

        match &tx.body {
            TxBody::Coinbase(cb) => {
                if idx != 0 {
                    return Err(ConsensusError::ExtraCoinbase(idx));
                }
                if !wit_bytes.is_empty() {
                    return Err(ConsensusError::NonEmptyCoinbaseWitness);
                }
                if (cb.version != PROTOCOL_VERSION && cb.version != TX_VERSION_V2)
                    || cb.chain_id != manifest.chain_id
                    || cb.height != hdr.height
                    || cb.parent_id != hdr.parent_id
                {
                    return Err(ConsensusError::CoinbaseMetaMismatch);
                }
            }
            TxBody::Normal(nb) => {
                if idx == 0 {
                    return Err(ConsensusError::MissingCoinbase);
                }
                if (nb.version != PROTOCOL_VERSION && nb.version != TX_VERSION_V2)
                    || nb.chain_id != manifest.chain_id
                {
                    return Err(ConsensusError::WrongChainId);
                }
            }
        }
    }

    if tx_merkle_root(&tx_ids) != hdr.tx_root {
        return Err(ConsensusError::TxRootMismatch);
    }
    if witness_merkle_root(&wit_ids) != hdr.witness_root {
        return Err(ConsensusError::WitnessRootMismatch);
    }

    Ok((raw_block_bytes, exp_target, tx_ids, wit_ids))
}

/// Core shared transition planner requiring an opaque `VerifiedHeaderToken` from `upow-pow`.
/// Performs ZERO mutations to `view`.
pub fn plan_block_transition(
    view: &dyn ChainReadView,
    block: &Block,
    token: &VerifiedHeaderToken,
) -> Result<ValidatedBlockDelta, ConsensusError> {
    let (raw_block_bytes, exp_target, tx_ids, _wit_ids) = precheck_block_before_pow(view, block)?;
    let hdr = &block.header;
    let bid = block_id(&hdr.encode());

    // Bind token cryptographically to this exact header, chain, target, and block ID.
    if token.header() != hdr
        || token.chain_id() != view.manifest().chain_id
        || token.expected_target() != exp_target
        || token.block_id() != bid
    {
        return Err(ConsensusError::InvalidPow);
    }

    plan_block_body_with_checked_header(view, block, raw_block_bytes, tx_ids, bid)
}

/// Internal body planner shared strictly with `sim_harness` (gated feature) so consensus logic
/// is never duplicated. NOT public.
pub(crate) fn plan_block_body_with_checked_header(
    view: &dyn ChainReadView,
    block: &Block,
    raw_block_bytes: Vec<u8>,
    tx_ids: Vec<Hash384>,
    bid: Hash384,
) -> Result<ValidatedBlockDelta, ConsensusError> {
    let hdr = &block.header;
    let prev_tip = view.tip().clone();
    let prev_minted = view.total_minted();
    let prev_burned = view.total_burned();
    let recent = view.recent_timestamps()?;
    let evicted_mtp_timestamp = if recent.len() >= MTP_WINDOW {
        recent.first().copied()
    } else {
        None
    };

    let mut overlay = BlockUtxoOverlay::new(view);
    let mut tx_undos: Vec<TxUndo> = Vec::with_capacity(block.transactions.len());
    let mut sum_fees: u128 = 0;
    let mut sum_burns: u128 = 0;

    // 1. Validate & stage normal transactions sequentially (indices 1..end) using shared validator
    let chain_id = view.manifest().chain_id;
    for (idx, tx) in block.transactions.iter().enumerate().skip(1) {
        if tx.body.is_coinbase() {
            return Err(ConsensusError::ExtraCoinbase(idx));
        }
        let v = validate_normal_tx_with_overlay(&mut overlay, chain_id, tx, hdr.height)?;
        sum_fees = sum_fees
            .checked_add(u128::from(v.fee))
            .ok_or(ConsensusError::AmountOverflow)?;
        sum_burns = sum_burns
            .checked_add(u128::from(v.burn))
            .ok_or(ConsensusError::AmountOverflow)?;

        for (op, _) in &v.spent {
            overlay.spend(*op);
        }
        let mut created_ops = Vec::with_capacity(v.created.len());
        for (op, rec) in v.created {
            overlay.insert(op, rec)?;
            created_ops.push(op);
        }
        tx_undos.push(TxUndo {
            spent: v.spent,
            created: created_ops,
        });
    }

    // 2. Validate & stage coinbase (exact claim == subsidy + sum_fees)
    let TxBody::Coinbase(cb) = &block.transactions[0].body else {
        return Err(ConsensusError::MissingCoinbase);
    };
    let exp_sub = block_subsidy(hdr.height);
    let exp_fee = u64::try_from(sum_fees).map_err(|_| ConsensusError::AmountOverflow)?;
    if cb.claimed_subsidy != exp_sub || cb.claimed_fee != exp_fee {
        return Err(ConsensusError::CoinbaseRewardMismatch {
            expected_sub: exp_sub,
            expected_fee: exp_fee,
            got_sub: cb.claimed_subsidy,
            got_fee: cb.claimed_fee,
        });
    }
    let total_cb = exp_sub
        .checked_add(exp_fee)
        .ok_or(ConsensusError::AmountOverflow)?;
    let mut cb_created = Vec::with_capacity(cb.outputs.len());
    if total_cb == 0 {
        if !cb.outputs.is_empty() {
            return Err(ConsensusError::CoinbaseOutputMismatch);
        }
    } else {
        if cb.outputs.is_empty() {
            return Err(ConsensusError::CoinbaseOutputMismatch);
        }
        let mut sum_out: u128 = 0;
        for (oi, out) in cb.outputs.iter().enumerate() {
            if out.amount == 0 {
                return Err(ConsensusError::ZeroValueOutput);
            }
            sum_out = sum_out
                .checked_add(u128::from(out.amount))
                .ok_or(ConsensusError::AmountOverflow)?;
            let output_index = u32::try_from(oi).map_err(|_| ConsensusError::AmountOverflow)?;
            let op = OutPoint {
                txid: tx_ids[0],
                output_index,
            };
            overlay.insert(
                op,
                UtxoRecord {
                    amount: out.amount,
                    owner: out.owner,
                    created_height: hdr.height,
                    is_coinbase: true,
                },
            )?;
            cb_created.push(op);
        }
        if sum_out != u128::from(total_cb) {
            return Err(ConsensusError::CoinbaseOutputMismatch);
        }
    }
    tx_undos.push(TxUndo {
        spent: Vec::new(),
        created: cb_created,
    });

    let new_minted = prev_minted
        .checked_add(u128::from(exp_sub))
        .ok_or(ConsensusError::AmountOverflow)?;
    let new_burned = prev_burned
        .checked_add(sum_burns)
        .ok_or(ConsensusError::AmountOverflow)?;
    let blk_work = hdr
        .target
        .block_work()
        .ok_or(ConsensusError::TargetMismatch)?;
    let new_work = prev_tip
        .work
        .checked_add(blk_work)
        .ok_or(ConsensusError::AmountOverflow)?;
    let mut mined_window = view.recent_mined_timestamps()?;
    mined_window.push(hdr.timestamp);
    if mined_window.len() > MTP_WINDOW {
        let drop_n = mined_window.len() - MTP_WINDOW;
        mined_window.drain(0..drop_n);
    }
    let new_daa_clock = if view.manifest().uses_daa03 {
        advance_daa_clock(
            hdr.height,
            prev_tip.daa_clock,
            &mined_window,
            view.manifest().daa_max_mtp_step_secs,
        )?
    } else {
        DaaClockState::GENESIS
    };
    let new_tip = TipInfo {
        block_id: bid,
        height: hdr.height,
        timestamp: hdr.timestamp,
        work: new_work,
        daa_clock: new_daa_clock,
    };

    // Compute exact net base delta (correctly handles same-block create -> spend)
    let mut net_deleted_from_base = Vec::new();
    let mut net_inserted_to_base = Vec::new();
    for (op, entry) in overlay.changes {
        match entry {
            None => {
                if view.get_utxo(&op)?.is_some() {
                    net_deleted_from_base.push(op);
                }
            }
            Some(rec) => {
                net_inserted_to_base.push((op, rec));
            }
        }
    }

    let undo = BlockUndo::from_verified_parts(
        bid,
        hdr.height,
        hdr.parent_id,
        hdr.timestamp,
        prev_tip.clone(),
        prev_minted,
        prev_burned,
        evicted_mtp_timestamp,
        tx_undos,
        None,
    )?;

    Ok(ValidatedBlockDelta {
        block_id: bid,
        header: *hdr,
        raw_block_bytes,
        prev_tip,
        new_tip,
        new_minted,
        new_burned,
        evicted_mtp_timestamp,
        net_deleted_from_base,
        net_inserted_to_base,
        undo,
    })
}

/// Validates ALL undo preconditions without mutating `view` (P0-04).
pub fn validate_undo_preconditions(
    view: &dyn ChainReadView,
    undo: &BlockUndo,
) -> Result<(), ConsensusError> {
    undo.verify_checksum()?;
    let tip = view.tip();
    if tip.height == 0 {
        return Err(ConsensusError::CannotUndoGenesis);
    }
    if undo.applied_block_id() != tip.block_id
        || undo.applied_height() != tip.height
        || undo.applied_timestamp() != tip.timestamp
    {
        return Err(ConsensusError::UndoBlockMismatch);
    }
    if undo.prev_tip().height.checked_add(1) != Some(tip.height) {
        return Err(ConsensusError::UndoPreconditionFailed(
            "prev_tip_height_mismatch",
        ));
    }
    if undo.applied_parent_id() != undo.prev_tip().block_id {
        return Err(ConsensusError::UndoPreconditionFailed(
            "applied_parent_mismatch",
        ));
    }
    let recent = view.recent_timestamps()?;
    if recent.last().copied() != Some(undo.applied_timestamp()) {
        return Err(ConsensusError::UndoPreconditionFailed(
            "mtp_last_timestamp_mismatch",
        ));
    }
    let expect_evicted = undo.applied_height() >= MTP_WINDOW as u64;
    if undo.evicted_mtp_timestamp().is_some() != expect_evicted {
        return Err(ConsensusError::UndoPreconditionFailed(
            "mtp_evicted_presence_mismatch",
        ));
    }

    // Dry-run reverse simulation against an overlay to guarantee no missing created record
    // or collision when restoring spent records.
    let mut sim = BlockUtxoOverlay::new(view);
    for tu in undo.tx_undos().iter().rev() {
        for op in &tu.created {
            if sim.get(op)?.is_none() {
                return Err(ConsensusError::UndoPreconditionFailed(
                    "missing_created_utxo",
                ));
            }
            sim.spend(*op);
        }
        for (op, rec) in &tu.spent {
            sim.insert(*op, rec.clone())
                .map_err(|_| ConsensusError::UndoPreconditionFailed("spent_restore_collision"))?;
        }
    }
    Ok(())
}
