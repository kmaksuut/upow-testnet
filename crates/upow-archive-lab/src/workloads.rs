//! Deterministic workload generators for Phase 8.9.4 storage experiments.
//!
//! Labels:
//! - `W1_REAL_DEVNET_POW`: genuine `UPOW-DEVNET-0.8-A` blocks mined with real 128 MiB Argon2d
//!   PoW (`verify_consensus_header_pow`).
//! - `W2..W5` (`sim-workload-gen` feature): `SYNTHETIC_SIM_CHAIN_NO_DEVNET_POW` on
//!   `SIM_TEST_CHAIN_ID` (hard-rejects `DEVNET_CHAIN_ID`!). Uses REAL `fips204` ML-DSA-44
//!   public keys and signatures verified by consensus rules, NOT PoW.
//! - `W6_BYTE_CONTROL_RANDOM`: `SYNTHETIC_BYTE_ONLY_CONTROL` opaque CSPRNG records testing
//!   the raw-escape bound (never labeled accepted blockchain blocks).

use rand::rngs::StdRng;
use rand::{RngCore, SeedableRng};
use upow_crypto::{block_id, MlDsa44KeyPair};
use upow_primitives::Hash384;

#[cfg(feature = "sim-workload-gen")]
use upow_consensus::sim_harness::sim_chain_id;
#[cfg(feature = "sim-workload-gen")]
use upow_consensus::{expected_next_target, ChainManifest, RefChainState};
#[cfg(feature = "sim-workload-gen")]
use upow_crypto::{auth_message, tx_id, tx_merkle_root, witness_id, witness_merkle_root, InputRecord};
#[cfg(feature = "sim-workload-gen")]
use upow_primitives::{
    AuthGroupWitness, Block, BlockHeader, CoinbaseBody, Hash256, NormalTxBody, OutPoint,
    Target256, Transaction, TxBody, TxInput, TxOutput, TxWitness, COINBASE_MATURITY,
    INITIAL_SUBSIDY, MAX_BLOCK_BYTES, MAX_NORMAL_TX_PER_BLOCK, MAX_TX_ITEMS, PROTOCOL_VERSION,
};

#[derive(Clone, Debug)]
pub struct WorkloadBundle {
    pub name: String,
    pub label: String,
    pub seed: u64,
    pub network_name: String,
    pub chain_id_hex: String,
    pub genesis_id_hex: String,
    pub genesis_timestamp: u64,
    pub blocks: Vec<(u64, Hash384, Vec<u8>)>,
}

/// Deterministic real `UPOW-DEVNET-0.8-A` workload with real Argon2d 128 MiB PoW.
pub fn generate_w1_real_devnet_pow(blocks_to_mine: usize, seed: u64) -> Result<WorkloadBundle, String> {
    use upow_consensus::ledger::build_block_template_from_view;
    use upow_consensus::{ChainManifest, RefChainState};
    use upow_pow::{verify_consensus_header_pow, ConsensusPowScratch};

    let manifest = ChainManifest::devnet_08_a();
    let mut state = RefChainState::new_devnet_genesis();
    let mut scratch = ConsensusPowScratch::try_new_devnet().map_err(|e| e.to_string())?;
    let kp = MlDsa44KeyPair::generate().map_err(|e| e.to_string())?;
    let miner_owner = kp.owner();

    let gen = upow_consensus::devnet_genesis_block();
    let gen_raw = gen.encode().map_err(|e| e.to_string())?;
    let gen_id = block_id(&gen.header.encode());
    let mut out = vec![(0u64, gen_id, gen_raw)];

    for _ in 0..blocks_to_mine {
        let ts = state.tip().timestamp.saturating_add(120);
        let mut blk = build_block_template_from_view(&state, &[], Vec::new(), miner_owner, 0, ts);
        let exp_target = state.expected_next_target();
        let mut found = None;
        for nonce in 0..10_000u64 {
            blk.header.nonce = nonce;
            if let Ok(tok) = verify_consensus_header_pow(
                &blk.header,
                &exp_target,
                &manifest.pow_limit,
                &manifest.chain_id,
                &mut scratch,
            ) {
                found = Some(tok);
                break;
            }
        }
        let tok = found.ok_or_else(|| "failed to mine devnet block within nonce cap".to_string())?;
        let bid = tok.block_id();
        let h = blk.header.height;
        let raw = blk.encode().map_err(|e| e.to_string())?;
        state
            .apply_block_with_verified_header(&blk, &tok)
            .map_err(|e| e.to_string())?;
        out.push((h, bid, raw));
    }

    Ok(WorkloadBundle {
        name: "W1_REAL_DEVNET_POW".into(),
        label: "REAL_DEVNET_ARGON2D_128MIB_POW".into(),
        seed,
        network_name: manifest.network_name.to_string(),
        chain_id_hex: manifest.chain_id.to_hex(),
        genesis_id_hex: manifest.genesis_id.to_hex(),
        genesis_timestamp: manifest.genesis_timestamp,
        blocks: out,
    })
}

/// Pure opaque byte control workload (CSPRNG bytes). Distinctly labeled; NOT accepted blocks.
pub fn generate_w6_random_bytes(count: usize, size_bytes: usize, seed: u64) -> Vec<Vec<u8>> {
    let mut rng = StdRng::seed_from_u64(seed);
    (0..count)
        .map(|_| {
            let mut b = vec![0u8; size_bytes];
            rng.fill_bytes(&mut b);
            b
        })
        .collect()
}

#[cfg(feature = "sim-workload-gen")]
fn sim_manifest_and_genesis() -> (ChainManifest, Block) {
    let chain_id = sim_chain_id();
    let genesis_ts = 1_760_000_000u64;
    let header = BlockHeader {
        version: PROTOCOL_VERSION,
        chain_id,
        height: 0,
        timestamp: genesis_ts,
        parent_id: Hash384::ZERO,
        tx_root: tx_merkle_root(&[]),
        witness_root: witness_merkle_root(&[]),
        target: Target256::POW_LIMIT,
        nonce: 0,
    };
    let genesis = Block {
        header,
        transactions: Vec::new(),
    };
    let gid = block_id(&genesis.header.encode());
    let manifest = ChainManifest {
        network_name: "UPOW-SIM-ARCHIVE-LAB",
        chain_id,
        genesis_id: gid,
        genesis_timestamp: genesis_ts,
        pow_limit: Target256::POW_LIMIT,
    };
    (manifest, genesis)
}

#[cfg(feature = "sim-workload-gen")]
#[allow(clippy::too_many_arguments)]
fn sign_normal_tx(
    chain_id: Hash256,
    utxo_op: OutPoint,
    utxo_amount: u64,
    utxo_created: u64,
    utxo_is_cb: bool,
    sender_kp: &MlDsa44KeyPair,
    receiver_owner: Hash384,
    change_owner: Hash384,
    n_outputs: usize,
    fee: u64,
) -> Result<(Transaction, Vec<TxOutput>), String> {
    let sender_owner = sender_kp.owner();
    let spendable = utxo_amount.saturating_sub(fee);
    let n_out = n_outputs.clamp(1, MAX_TX_ITEMS);
    let per = spendable / (n_out as u64);
    let rem = spendable % (n_out as u64);
    let mut outputs = Vec::with_capacity(n_out);
    for i in 0..n_out {
        let amt = per + if i == 0 { rem } else { 0 };
        if amt == 0 {
            return Err("zero output amount while generating sim tx".into());
        }
        let own = if i == 0 { receiver_owner } else { change_owner };
        outputs.push(TxOutput { amount: amt, owner: own });
    }
    let nb = NormalTxBody {
        version: PROTOCOL_VERSION,
        chain_id,
        inputs: vec![TxInput {
            outpoint: utxo_op,
            auth_group_index: 0,
        }],
        outputs: outputs.clone(),
        fee,
        burn: 0,
    };
    let body_bytes = nb.encode().map_err(|e| e.to_string())?;
    let msg = auth_message(
        &body_bytes,
        &[InputRecord {
            amount: utxo_amount,
            owner: sender_owner,
            created_height: utxo_created,
            is_coinbase: utxo_is_cb,
        }],
        0,
    );
    let sig = sender_kp.sign_pure(msg.as_bytes()).map_err(|e| e.to_string())?;
    let tx = Transaction {
        body: TxBody::Normal(nb),
        witness: TxWitness::v1(vec![AuthGroupWitness {
            public_key: sender_kp.pk.0,
            signature: sig.0,
        }]),
    };
    Ok((tx, outputs))
}

#[cfg(feature = "sim-workload-gen")]
fn build_sim_chain(
    name: &str,
    seed: u64,
    total_blocks: usize,
    repeated_owner_pool: bool,
    tx_plan: impl Fn(usize) -> usize,
    fanout_outputs: impl Fn(usize) -> usize,
    max_txs_cap: usize,
) -> Result<WorkloadBundle, String> {
    let (manifest, genesis) = sim_manifest_and_genesis();
    let mut state = RefChainState::new_from_manifest(manifest.clone());

    // Store non-Clone MlDsa44KeyPair values in a Vec and reference by index.
    let mut keys: Vec<(MlDsa44KeyPair, Hash384)> = Vec::new();
    let gen_key = |keys: &mut Vec<(MlDsa44KeyPair, Hash384)>| -> Result<usize, String> {
        let kp = MlDsa44KeyPair::generate().map_err(|e| e.to_string())?;
        let own = kp.owner();
        let idx = keys.len();
        keys.push((kp, own));
        Ok(idx)
    };

    if repeated_owner_pool {
        for _ in 0..16 {
            let _ = gen_key(&mut keys)?;
        }
    }
    let pool_len = 16usize;

    // Available spendable UTXOs: (outpoint, amount, created_height, is_cb, key_idx)
    let mut live_utxos: Vec<(OutPoint, u64, u64, bool, usize)> = Vec::new();
    let gen_raw = genesis.encode().map_err(|e| e.to_string())?;
    let mut out = vec![(0u64, manifest.genesis_id, gen_raw)];

    for h in 1..=total_blocks {
        let h_u64 = h as u64;
        let ts = state.tip().timestamp.saturating_add(120);
        let parent_id = state.tip().block_id;
        let exp_target = expected_next_target(
            h_u64,
            state.tip().height,
            state.tip().timestamp,
            manifest.genesis_timestamp,
            manifest.pow_limit,
        );

        let desired_txs = tx_plan(h).min(max_txs_cap).min(MAX_NORMAL_TX_PER_BLOCK);
        let mut txs_normal: Vec<Transaction> = Vec::new();
        let mut fees_sum = 0u64;
        let mut new_utxos_pending: Vec<(OutPoint, u64, u64, bool, usize)> = Vec::new();

        let mut mature_indices = Vec::new();
        for (idx, u) in live_utxos.iter().enumerate() {
            if !u.3 || h_u64 >= u.2.saturating_add(COINBASE_MATURITY) {
                mature_indices.push(idx);
            }
        }
        let mut consumed_indices = Vec::new();
        let mut block_bytes_est = 238usize + 175usize;
        let mut tx_ord = 0usize;
        for idx in mature_indices {
            if txs_normal.len() >= desired_txs {
                break;
            }
            let (op, amt, ch, is_cb, sender_key_idx) = live_utxos[idx];
            let fee = 100u64;
            if amt < 2_000 {
                continue;
            }
            let n_out = fanout_outputs(h).clamp(1, 32);
            if amt < fee + (n_out as u64) * 100 {
                continue;
            }
            let next_key_idx = if repeated_owner_pool {
                (h + tx_ord) % pool_len
            } else {
                gen_key(&mut keys)?
            };
            let next_own = keys[next_key_idx].1;
            let (tx, outs) = sign_normal_tx(
                manifest.chain_id,
                op,
                amt,
                ch,
                is_cb,
                &keys[sender_key_idx].0,
                next_own,
                next_own,
                n_out,
                fee,
            )?;
            let tx_framed_len = tx.encode_framed().map_err(|e| e.to_string())?.len();
            if block_bytes_est + tx_framed_len > MAX_BLOCK_BYTES - 1024 {
                break;
            }
            block_bytes_est += tx_framed_len;
            let body_enc = tx.body.encode().map_err(|e| e.to_string())?;
            let tid = tx_id(&body_enc);
            for (vi, o) in outs.iter().enumerate() {
                new_utxos_pending.push((
                    OutPoint {
                        txid: tid,
                        output_index: vi as u32,
                    },
                    o.amount,
                    h_u64,
                    false,
                    next_key_idx,
                ));
            }
            fees_sum = fees_sum.saturating_add(fee);
            txs_normal.push(tx);
            consumed_indices.push(idx);
            tx_ord += 1;
        }

        consumed_indices.sort_unstable_by(|a, b| b.cmp(a));
        for idx in consumed_indices {
            live_utxos.swap_remove(idx);
        }

        let cb_key_idx = if repeated_owner_pool {
            h % pool_len
        } else {
            gen_key(&mut keys)?
        };
        let cb_owner = keys[cb_key_idx].1;
        let sub = INITIAL_SUBSIDY;
        let cb_amt = sub.saturating_add(fees_sum);
        let cb_tx = Transaction {
            body: TxBody::Coinbase(CoinbaseBody {
                version: PROTOCOL_VERSION,
                chain_id: manifest.chain_id,
                height: h_u64,
                parent_id,
                extra_nonce: 0,
                claimed_subsidy: sub,
                claimed_fee: fees_sum,
                outputs: vec![TxOutput {
                    amount: cb_amt,
                    owner: cb_owner,
                }],
            }),
            witness: TxWitness::empty(),
        };
        let cb_tid = tx_id(&cb_tx.body.encode().map_err(|e| e.to_string())?);
        live_utxos.push((
            OutPoint {
                txid: cb_tid,
                output_index: 0,
            },
            cb_amt,
            h_u64,
            true,
            cb_key_idx,
        ));
        live_utxos.extend(new_utxos_pending);

        let mut all_txs = Vec::with_capacity(1 + txs_normal.len());
        all_txs.push(cb_tx);
        all_txs.extend(txs_normal);

        let mut tids = Vec::with_capacity(all_txs.len());
        let mut wids = Vec::with_capacity(all_txs.len());
        for tx in &all_txs {
            let bb = tx.body.encode().map_err(|e| e.to_string())?;
            let wb = tx
                .witness
                .encode_for(tx.body.is_coinbase())
                .map_err(|e| e.to_string())?;
            tids.push(tx_id(&bb));
            wids.push(witness_id(&bb, &wb));
        }

        let blk = Block {
            header: BlockHeader {
                version: PROTOCOL_VERSION,
                chain_id: manifest.chain_id,
                height: h_u64,
                timestamp: ts,
                parent_id,
                tx_root: tx_merkle_root(&tids),
                witness_root: witness_merkle_root(&wids),
                target: exp_target,
                nonce: h_u64,
            },
            transactions: all_txs,
        };
        let bid = block_id(&blk.header.encode());
        let raw = blk.encode().map_err(|e| e.to_string())?;
        state
            .apply_block_for_sim_harness_only(&blk)
            .map_err(|e| e.to_string())?;
        out.push((h_u64, bid, raw));
    }

    Ok(WorkloadBundle {
        name: name.into(),
        label: "SYNTHETIC_SIM_CHAIN_NO_DEVNET_POW".into(),
        seed,
        network_name: manifest.network_name.to_string(),
        chain_id_hex: manifest.chain_id.to_hex(),
        genesis_id_hex: manifest.genesis_id.to_hex(),
        genesis_timestamp: manifest.genesis_timestamp,
        blocks: out,
    })
}

/// W2: Dense valid ML-DSA-44 signed workload with repeated owners (16-keypool reuse).
#[cfg(feature = "sim-workload-gen")]
pub fn generate_w2_sim_dense_repeated(seed: u64) -> Result<WorkloadBundle, String> {
    build_sim_chain(
        "W2_SIM_DENSE_REPEATED",
        seed,
        164,
        true,
        |h| if h <= 102 { 0 } else { 64 },
        |h| if h <= 105 { 16 } else { 2 },
        64,
    )
}

/// W3: Dense valid ML-DSA-44 signed workload with independent fresh keypair per tx.
#[cfg(feature = "sim-workload-gen")]
pub fn generate_w3_sim_dense_independent(seed: u64) -> Result<WorkloadBundle, String> {
    build_sim_chain(
        "W3_SIM_DENSE_INDEPENDENT",
        seed,
        140,
        false,
        |h| if h <= 102 { 0 } else { 40 },
        |h| if h <= 105 { 16 } else { 2 },
        40,
    )
}

/// W4 (held-out unseen workload): Bursty alternating sparse coinbase stretches & signed bursts.
#[cfg(feature = "sim-workload-gen")]
pub fn generate_w4_sim_bursty_mixed(seed: u64) -> Result<WorkloadBundle, String> {
    build_sim_chain(
        "W4_SIM_BURSTY_MIXED",
        seed,
        240,
        true,
        |h| {
            if h <= 102 {
                0
            } else if ((h - 103) / 16) % 2 == 0 {
                48
            } else {
                0
            }
        },
        |h| if h <= 105 { 16 } else { 2 },
        48,
    )
}

/// W5 (held-out): Near-8 MiB valid signed blocks (~2,000 ML-DSA-44 txs/block).
#[cfg(feature = "sim-workload-gen")]
pub fn generate_w5_sim_near_limit(seed: u64, repeated: bool) -> Result<WorkloadBundle, String> {
    build_sim_chain(
        if repeated {
            "W5A_SIM_NEAR_LIMIT_REPEATED"
        } else {
            "W5B_SIM_NEAR_LIMIT_INDEPENDENT"
        },
        seed,
        106,
        repeated,
        |h| {
            if h <= 100 {
                0
            } else if h == 101 {
                1
            } else if h == 102 {
                16
            } else if h == 103 {
                128
            } else {
                2_048
            }
        },
        |h| if h <= 103 { 16 } else { 1 },
        2_048,
    )
}
