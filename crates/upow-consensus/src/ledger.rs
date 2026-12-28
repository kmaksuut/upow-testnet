//! Atomic in-memory reference UTXO ledger (`UPOW-DEVNET-0.8-A`, Phase 8.3A hardened).
//!
//! Security guarantees:
//! - All fields of `RefChainState` are private; access is via read-only getters.
//! - ZERO `verify_pow: bool` bypass flags in production API.
//! - `reorg_atomic` enforces full 128 MiB PoW, exact undo binding, `is_better_tip` fork choice,
//!   and restores prestate on EVERY error branch (including undo failures).
//! - Rolling `MTP_WINDOW` (11) timestamp buffer prevents unbounded history growth.

use std::collections::{BTreeMap, VecDeque};

use upow_crypto::{
    auth_message, tx_id, tx_merkle_root, witness_id, witness_merkle_root, InputRecord,
};
use upow_pow::{verify_consensus_header_pow, ConsensusPowScratch, VerifiedHeaderToken};
use upow_primitives::{
    Block, Hash256, Hash384, OutPoint, Target256, Transaction, TxBody, TxOutput,
    MAX_COINBASE_OUTPUTS, MTP_WINDOW, PROTOCOL_VERSION, TX_VERSION_V2, U512,
};

use crate::difficulty::expected_next_target;
use crate::fingerprint::StateFingerprintHasher;
use crate::monetary::block_subsidy;
use crate::transition::{
    is_better_tip, plan_block_transition, precheck_block_before_pow, validate_undo_preconditions,
    BlockUndo, ChainManifest, ChainReadView, ConsensusError, TipInfo, UtxoRecord,
    ValidatedBlockDelta,
};

/// In-memory reference chain state with private validated fields.
#[derive(Clone, Debug)]
pub struct RefChainState {
    manifest: ChainManifest,
    tip: TipInfo,
    recent_timestamps: VecDeque<u64>,
    utxos: BTreeMap<OutPoint, UtxoRecord>,
    total_minted: u64,
    total_burned: u64,
}

impl RefChainState {
    pub fn new_devnet_genesis() -> Self {
        Self::new_from_manifest(ChainManifest::devnet_08_a())
    }

    pub fn new_from_manifest(manifest: ChainManifest) -> Self {
        let mut recent_timestamps = VecDeque::with_capacity(MTP_WINDOW);
        recent_timestamps.push_back(manifest.genesis_timestamp);
        let tip = TipInfo {
            block_id: manifest.genesis_id,
            height: 0,
            timestamp: manifest.genesis_timestamp,
            work: U512::ZERO,
        };
        Self {
            manifest,
            tip,
            recent_timestamps,
            utxos: BTreeMap::new(),
            total_minted: 0,
            total_burned: 0,
        }
    }

    pub fn manifest(&self) -> &ChainManifest {
        &self.manifest
    }

    pub fn chain_id(&self) -> Hash256 {
        self.manifest.chain_id
    }

    pub fn pow_limit(&self) -> Target256 {
        self.manifest.pow_limit
    }

    pub fn tip(&self) -> &TipInfo {
        &self.tip
    }

    pub fn total_minted(&self) -> u64 {
        self.total_minted
    }

    pub fn total_burned(&self) -> u64 {
        self.total_burned
    }

    pub fn circulating(&self) -> u64 {
        self.total_minted - self.total_burned
    }

    pub fn utxo_count(&self) -> usize {
        self.utxos.len()
    }

    pub fn get_utxo(&self, op: &OutPoint) -> Option<&UtxoRecord> {
        self.utxos.get(op)
    }

    pub fn utxos_iter(&self) -> impl Iterator<Item = (&OutPoint, &UtxoRecord)> {
        self.utxos.iter()
    }

    pub fn recent_timestamps_slice(&self) -> Vec<u64> {
        self.recent_timestamps.iter().copied().collect()
    }

    pub fn expected_next_target(&self) -> Target256 {
        expected_next_target(
            self.tip.height.checked_add(1).expect("height overflow"),
            self.tip.height,
            self.tip.timestamp,
            self.manifest.genesis_timestamp,
            self.manifest.pow_limit,
        )
    }

    /// Streaming `UPOW-STATE-FP-v1` fingerprint (identical to `SqliteChainStore`).
    pub fn fingerprint(&self) -> Hash384 {
        let ts = self.recent_timestamps_slice();
        let mut h = StateFingerprintHasher::new(
            &self.manifest,
            &self.tip,
            self.total_minted,
            self.total_burned,
            &ts,
            self.utxos.len() as u64,
        )
        .expect("RefChainState invariants always valid");
        for (op, rec) in &self.utxos {
            h.push_utxo(op, rec)
                .expect("BTreeMap yields strictly ascending OutPoints");
        }
        h.finalize().expect("exact UTXO count")
    }

    /// Fully validates (including real 128 MiB Argon2d PoW) and atomically applies `block`.
    /// On error, `self` is completely unchanged.
    pub fn apply_block(
        &mut self,
        block: &Block,
        scratch: &mut ConsensusPowScratch,
    ) -> Result<BlockUndo, ConsensusError> {
        let (_raw, exp_target, _tids, _wids) = precheck_block_before_pow(self, block)?;
        let token = verify_consensus_header_pow(
            &block.header,
            &exp_target,
            &self.manifest.pow_limit,
            &self.manifest.chain_id,
            scratch,
        )
        .map_err(|_| ConsensusError::InvalidPow)?;
        self.apply_block_with_verified_header(block, &token)
    }

    /// Applies `block` using an opaque `VerifiedHeaderToken` produced strictly by `upow-pow`.
    pub fn apply_block_with_verified_header(
        &mut self,
        block: &Block,
        token: &VerifiedHeaderToken,
    ) -> Result<BlockUndo, ConsensusError> {
        let delta = plan_block_transition(self, block, token)?;
        self.commit_delta(delta)
    }

    fn commit_delta(&mut self, delta: ValidatedBlockDelta) -> Result<BlockUndo, ConsensusError> {
        // Delta has already been fully verified against `self` overlay; apply net changes atomically.
        for op in &delta.net_deleted_from_base {
            let removed = self.utxos.remove(op);
            debug_assert!(removed.is_some());
        }
        for (op, rec) in delta.net_inserted_to_base {
            let prev = self.utxos.insert(op, rec);
            debug_assert!(prev.is_none());
        }
        self.tip = delta.new_tip;
        self.total_minted = delta.new_minted;
        self.total_burned = delta.new_burned;
        if self.recent_timestamps.len() >= MTP_WINDOW {
            let evicted = self.recent_timestamps.pop_front();
            debug_assert_eq!(evicted, delta.evicted_mtp_timestamp);
        }
        self.recent_timestamps.push_back(delta.header.timestamp);
        Ok(delta.undo)
    }

    /// Exact validated inverse of `apply_block`. Checks ALL preconditions before any mutation.
    pub fn undo_block(&mut self, undo: &BlockUndo) -> Result<(), ConsensusError> {
        validate_undo_preconditions(self, undo)?;
        for tu in undo.tx_undos().iter().rev() {
            for op in &tu.created {
                let removed = self.utxos.remove(op);
                debug_assert!(removed.is_some());
            }
            for (op, rec) in &tu.spent {
                let prev = self.utxos.insert(*op, rec.clone());
                debug_assert!(prev.is_none());
            }
        }
        self.tip = undo.prev_tip().clone();
        self.total_minted = undo.prev_minted();
        self.total_burned = undo.prev_burned();
        let popped = self.recent_timestamps.pop_back();
        debug_assert_eq!(popped, Some(undo.applied_timestamp()));
        if let Some(evicted) = undo.evicted_mtp_timestamp() {
            self.recent_timestamps.push_front(evicted);
        }
        Ok(())
    }

    /// Atomically reorgs onto `new_branch` iff:
    /// 1. `new_branch` is non-empty,
    /// 2. every undo in `old_undos` passes full validation in reverse order,
    /// 3. every block in `new_branch` passes full validation INCLUDING real 128 MiB PoW,
    /// 4. candidate final tip strictly beats the original active tip (`is_better_tip`).
    ///
    /// On ANY error (including undo failure!), `self` is restored verbatim to its prestate.
    pub fn reorg_atomic(
        &mut self,
        old_undos: &[BlockUndo],
        new_branch: &[Block],
        scratch: &mut ConsensusPowScratch,
    ) -> Result<Vec<BlockUndo>, ConsensusError> {
        if new_branch.is_empty() {
            return Err(ConsensusError::EmptyReorgBranch);
        }
        let orig_tip = self.tip.clone();
        let mut staged = self.clone();
        for u in old_undos.iter().rev() {
            staged.undo_block(u)?;
        }
        let mut new_undos = Vec::with_capacity(new_branch.len());
        for blk in new_branch {
            let u = staged.apply_block(blk, scratch)?;
            new_undos.push(u);
        }
        if !is_better_tip(&staged.tip, &orig_tip) {
            return Err(ConsensusError::ForkChoiceRejected);
        }
        *self = staged;
        Ok(new_undos)
    }

    /// Test-only synthetic oracle apply (strictly gated behind `feature = "test-harness"`).
    /// HARD-REJECTS `UPOW-DEVNET-0.8-A` ChainID so it can NEVER forge a devnet block!
    #[cfg(feature = "test-harness")]
    pub fn apply_block_for_sim_harness_only(
        &mut self,
        block: &Block,
    ) -> Result<BlockUndo, ConsensusError> {
        sim_harness::ensure_not_devnet(self.manifest.chain_id)?;
        let (raw, _exp_target, tx_ids, _wids) = precheck_block_before_pow(self, block)?;
        let bid = upow_crypto::block_id(&block.header.encode());
        let delta =
            crate::transition::plan_block_body_with_checked_header(self, block, raw, tx_ids, bid)?;
        self.commit_delta(delta)
    }

    #[cfg(feature = "test-harness")]
    pub fn reorg_for_sim_harness_only(
        &mut self,
        old_undos: &[BlockUndo],
        new_branch: &[Block],
    ) -> Result<Vec<BlockUndo>, ConsensusError> {
        sim_harness::ensure_not_devnet(self.manifest.chain_id)?;
        if new_branch.is_empty() {
            return Err(ConsensusError::EmptyReorgBranch);
        }
        let orig_tip = self.tip.clone();
        let mut staged = self.clone();
        for u in old_undos.iter().rev() {
            staged.undo_block(u)?;
        }
        let mut new_undos = Vec::with_capacity(new_branch.len());
        for blk in new_branch {
            let u = staged.apply_block_for_sim_harness_only(blk)?;
            new_undos.push(u);
        }
        if !is_better_tip(&staged.tip, &orig_tip) {
            return Err(ConsensusError::ForkChoiceRejected);
        }
        *self = staged;
        Ok(new_undos)
    }
}

impl ChainReadView for RefChainState {
    fn manifest(&self) -> &ChainManifest {
        &self.manifest
    }
    fn tip(&self) -> &TipInfo {
        &self.tip
    }
    fn recent_timestamps(&self) -> Result<Vec<u64>, ConsensusError> {
        Ok(self.recent_timestamps_slice())
    }
    fn total_minted(&self) -> u64 {
        self.total_minted
    }
    fn total_burned(&self) -> u64 {
        self.total_burned
    }
    fn get_utxo(&self, op: &OutPoint) -> Result<Option<UtxoRecord>, ConsensusError> {
        Ok(self.utxos.get(op).cloned())
    }
}

/// Strictly isolated synthetic simulation harness (`test-harness` feature only).
#[cfg(feature = "test-harness")]
pub mod sim_harness {
    use super::*;
    use upow_crypto::{block_id, chain_id_from_name};
    use upow_primitives::{BlockHeader, DEVNET_CHAIN_ID_BYTES, GENESIS_TIMESTAMP};

    pub const SIM_NETWORK_NAME: &str = "UPOW-UNIT-TEST-ORACLE-ONLY";

    pub fn sim_chain_id() -> Hash256 {
        chain_id_from_name(SIM_NETWORK_NAME)
    }

    pub fn ensure_not_devnet(chain_id: Hash256) -> Result<(), ConsensusError> {
        if chain_id.0 == DEVNET_CHAIN_ID_BYTES {
            return Err(ConsensusError::WrongChainId);
        }
        Ok(())
    }

    pub fn sim_manifest() -> ChainManifest {
        let cid = sim_chain_id();
        assert_ne!(cid.0, DEVNET_CHAIN_ID_BYTES);
        let hdr = BlockHeader {
            version: PROTOCOL_VERSION,
            chain_id: cid,
            height: 0,
            timestamp: GENESIS_TIMESTAMP,
            parent_id: Hash384::ZERO,
            tx_root: tx_merkle_root(&[]),
            witness_root: witness_merkle_root(&[]),
            target: Target256::POW_LIMIT,
            nonce: 0,
        };
        let gid = block_id(&hdr.encode());
        ChainManifest {
            network_name: SIM_NETWORK_NAME,
            chain_id: cid,
            genesis_id: gid,
            genesis_timestamp: GENESIS_TIMESTAMP,
            pow_limit: Target256::POW_LIMIT,
        }
    }

    pub fn plan_sim_block(
        view: &dyn ChainReadView,
        block: &Block,
    ) -> Result<ValidatedBlockDelta, ConsensusError> {
        ensure_not_devnet(view.manifest().chain_id)?;
        let (raw, _exp_target, tx_ids, _wids) = precheck_block_before_pow(view, block)?;
        let bid = block_id(&block.header.encode());
        crate::transition::plan_block_body_with_checked_header(view, block, raw, tx_ids, bid)
    }
}

/// Helper to build a signed normal transaction for tests/CLI/miners.
pub fn build_signed_tx(
    chain_id: Hash256,
    inputs: Vec<(OutPoint, &upow_crypto::MlDsa44KeyPair, &UtxoRecord)>,
    outputs: Vec<upow_primitives::TxOutput>,
    fee: u64,
    burn: u64,
) -> Transaction {
    use upow_primitives::{AuthGroupWitness, NormalTxBody, TxInput, TxWitness};
    let mut group_map: BTreeMap<Hash384, &upow_crypto::MlDsa44KeyPair> = BTreeMap::new();
    for (_, kp, _) in &inputs {
        group_map.insert(kp.owner(), *kp);
    }
    let owners: Vec<Hash384> = group_map.keys().copied().collect();
    let tx_inputs: Vec<TxInput> = inputs
        .iter()
        .map(|(op, kp, _)| {
            let gi = owners.iter().position(|o| *o == kp.owner()).unwrap() as u16;
            TxInput {
                outpoint: *op,
                auth_group_index: gi,
            }
        })
        .collect();
    let input_records: Vec<InputRecord> = inputs
        .iter()
        .map(|(_, _, r)| InputRecord {
            amount: r.amount,
            owner: r.owner,
            created_height: r.created_height,
            is_coinbase: r.is_coinbase,
        })
        .collect();
    let body = TxBody::Normal(NormalTxBody {
        version: PROTOCOL_VERSION,
        chain_id,
        inputs: tx_inputs,
        outputs,
        fee,
        burn,
    });
    let body_bytes = body.encode().expect("valid tx body");
    let mut groups = Vec::with_capacity(owners.len());
    for (gi, owner) in owners.iter().enumerate() {
        let kp = group_map[owner];
        let msg = auth_message(&body_bytes, &input_records, gi as u16);
        let sig = kp.sign_pure(&msg.0).expect("ML-DSA-44 sign");
        groups.push(AuthGroupWitness {
            public_key: kp.pk.0,
            signature: sig.0,
        });
    }
    Transaction {
        body,
        witness: TxWitness::v1(groups),
    }
}

/// Helper to build a valid coinbase transaction + block header template (unmined nonce=0).
pub fn build_block_template(
    state: &RefChainState,
    normal_txs: Vec<Transaction>,
    miner_owner: Hash384,
    extra_nonce: u64,
    timestamp: u64,
) -> Block {
    let ts = state.recent_timestamps_slice();
    build_block_template_from_view(state, &ts, normal_txs, miner_owner, extra_nonce, timestamp)
}

/// Helper to build a valid block template from any `ChainReadView` (used by CLI miner/tests).
/// Deterministically splits `total_reward` across weighted `(owner, weight)` shares.
///
/// Guarantees:
/// - Duplicate owners are coalesced before splitting (reduces PQ UTXO bloat).
/// - Zero-weight entries are ignored and output count is capped at `MAX_COINBASE_OUTPUTS`.
/// - Every returned output has `amount > 0` and exact sum equals `total_reward`
///   (unless `total_reward == 0` or no positive-weight shares are provided).
pub fn split_coinbase_reward_proportional(
    total_reward: u64,
    shares: &[(Hash384, u64)],
) -> Vec<TxOutput> {
    if total_reward == 0 {
        return Vec::new();
    }
    let mut coalesced: BTreeMap<Hash384, u128> = BTreeMap::new();
    for &(owner, weight) in shares {
        if weight == 0 {
            continue;
        }
        *coalesced.entry(owner).or_insert(0) += u128::from(weight);
    }
    if coalesced.is_empty() {
        return Vec::new();
    }
    let mut ranked: Vec<(Hash384, u128)> = coalesced.into_iter().collect();
    ranked.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0 .0.cmp(&b.0 .0)));
    ranked.truncate(MAX_COINBASE_OUTPUTS);

    let total_weight: u128 = ranked.iter().map(|(_, w)| *w).sum();
    let total_u128 = u128::from(total_reward);
    let mut amounts: Vec<u64> = Vec::with_capacity(ranked.len());
    let mut sum_base: u64 = 0;
    for &(_, w) in &ranked {
        let share = (total_u128 * w / total_weight) as u64;
        sum_base = sum_base.saturating_add(share);
        amounts.push(share);
    }
    let rem = total_reward.saturating_sub(sum_base);
    if rem > 0 {
        amounts[0] = amounts[0].saturating_add(rem);
    }
    ranked
        .into_iter()
        .zip(amounts)
        .filter(|(_, amt)| *amt > 0)
        .map(|((owner, _), amount)| TxOutput { amount, owner })
        .collect()
}

pub fn build_block_template_from_view(
    view: &dyn ChainReadView,
    recent_timestamps: &[u64],
    normal_txs: Vec<Transaction>,
    miner_owner: Hash384,
    extra_nonce: u64,
    timestamp: u64,
) -> Block {
    let tip = view.tip();
    let height = tip.height + 1;
    let subsidy = block_subsidy(height);
    let fee_sum: u64 = normal_txs
        .iter()
        .map(|tx| match &tx.body {
            TxBody::Normal(n) => n.fee,
            TxBody::Coinbase(_) => 0,
        })
        .sum();
    let total = subsidy + fee_sum;
    let outputs = if total > 0 {
        vec![TxOutput {
            amount: total,
            owner: miner_owner,
        }]
    } else {
        Vec::new()
    };
    build_multi_output_block_template_from_view(
        view,
        recent_timestamps,
        normal_txs,
        outputs,
        extra_nonce,
        timestamp,
    )
}

/// Builds a block template whose coinbase distributes rewards across `coinbase_outputs`.
/// Uses `PROTOCOL_VERSION` (1) for `<= 1` output and `TX_VERSION_V2` (2) for `>= 2` outputs.
pub fn build_multi_output_block_template_from_view(
    view: &dyn ChainReadView,
    _recent_timestamps: &[u64],
    normal_txs: Vec<Transaction>,
    coinbase_outputs: Vec<TxOutput>,
    extra_nonce: u64,
    timestamp: u64,
) -> Block {
    use upow_primitives::{BlockHeader, CoinbaseBody, TxWitness};
    let manifest = view.manifest();
    let tip = view.tip();
    let height = tip.height + 1;
    let subsidy = block_subsidy(height);
    let fee_sum: u64 = normal_txs
        .iter()
        .map(|tx| match &tx.body {
            TxBody::Normal(n) => n.fee,
            TxBody::Coinbase(_) => 0,
        })
        .sum();
    let cb_version = if coinbase_outputs.len() > 1 {
        TX_VERSION_V2
    } else {
        PROTOCOL_VERSION
    };
    let cb = Transaction {
        body: TxBody::Coinbase(CoinbaseBody {
            version: cb_version,
            chain_id: manifest.chain_id,
            height,
            parent_id: tip.block_id,
            extra_nonce,
            claimed_subsidy: subsidy,
            claimed_fee: fee_sum,
            outputs: coinbase_outputs,
        }),
        witness: TxWitness::empty(),
    };
    let mut transactions = Vec::with_capacity(1 + normal_txs.len());
    transactions.push(cb);
    transactions.extend(normal_txs);

    let mut tids = Vec::with_capacity(transactions.len());
    let mut wids = Vec::with_capacity(transactions.len());
    for tx in &transactions {
        let b = tx.body.encode().expect("valid tx body");
        let w = tx
            .witness
            .encode_for_body(&tx.body)
            .expect("valid witness");
        tids.push(tx_id(&b));
        wids.push(witness_id(&b, &w));
    }
    Block {
        header: BlockHeader {
            version: PROTOCOL_VERSION,
            chain_id: manifest.chain_id,
            height,
            timestamp,
            parent_id: tip.block_id,
            tx_root: tx_merkle_root(&tids),
            witness_root: witness_merkle_root(&wids),
            target: expected_next_target(
                height,
                tip.height,
                tip.timestamp,
                manifest.genesis_timestamp,
                manifest.pow_limit,
            ),
            nonce: 0,
        },
        transactions,
    }
}
