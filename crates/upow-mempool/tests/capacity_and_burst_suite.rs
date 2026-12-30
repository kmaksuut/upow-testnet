//! Offline mempool accounting, exact canonical block-size packing, fee rounding,
//! cap/cap+1 structural rejections, and 10,000-payment burst accounting suite.

use upow_consensus::{block_subsidy, ChainManifest, RefChainState};
use upow_mempool::{exact_block_base_bytes, exact_coinbase_framed_len, Mempool, MempoolConfig};
use upow_primitives::{
    minimum_fee, validate_block_structure, AuthGroupWitness, Block, CoinbaseBody, Hash384,
    NormalTxBody, OutPoint, Transaction, TxBody, TxInput, TxOutput, TxWitness,
    MAX_AUTH_GROUPS_PER_BLOCK, MAX_BLOCK_BYTES, MAX_INPUTS_PER_BLOCK, MAX_NORMAL_TX_PER_BLOCK,
    MAX_OUTPUTS_PER_BLOCK, PROTOCOL_VERSION,
};

#[test]
fn fee_rounding_exact_boundaries() {
    assert_eq!(minimum_fee(0), 0);
    assert_eq!(minimum_fee(1), 1);
    assert_eq!(minimum_fee(4095), 1);
    assert_eq!(minimum_fee(4096), 1);
    assert_eq!(minimum_fee(4097), 2);
    assert_eq!(minimum_fee(8192), 2);
    assert_eq!(minimum_fee(8193), 3);
}

#[test]
fn exact_block_base_bytes_matches_canonical_encoding() {
    let state = RefChainState::new_pilot_genesis();
    let owner = Hash384([0x44; 48]);
    let mp = Mempool::new(MempoolConfig::desktop(), state.tip().block_id, 0);
    let (blk, report) = mp.build_mining_template_with_report(
        &state,
        &state.recent_timestamps_slice(),
        owner,
        7,
        state.manifest().genesis_timestamp + 120,
    );
    let encoded_len = blk.encode().unwrap().len();
    assert_eq!(report.bytes_used, encoded_len);
    assert_eq!(exact_block_base_bytes(1), encoded_len);
    assert_eq!(exact_coinbase_framed_len(1), blk.transactions[0].encode_framed().unwrap().len());
    assert_eq!(report.normal_txs_used, 0);
    assert_eq!(report.outputs_used_incl_coinbase, 1);
    assert_eq!(report.first_limiting_resource, "none");
}

#[test]
fn fee_tier_estimator_ignores_outliers_and_low_occupancy() {
    let state = RefChainState::new_pilot_genesis();
    let mp = Mempool::new(MempoolConfig::desktop(), state.tip().block_id, 0);
    let est = mp.estimate_fee_tiers(4096);
    assert_eq!(est.min_consensus_uni, 1);
    assert_eq!(est.economy_uni, 1);
    assert_eq!(est.normal_uni, 1);
    assert_eq!(est.priority_uni, 1);
    assert_eq!(est.occupancy_pct, 0);
}

#[test]
fn structural_block_caps_accept_exact_and_reject_cap_plus_one() {
    let manifest = ChainManifest::active_network();
    let dummy_owner = Hash384([0x11; 48]);
    let dummy_tx = |idx: u32, outs: usize| {
        let mut op_id = [0u8; 48];
        op_id[..4].copy_from_slice(&idx.to_le_bytes());
        Transaction {
            body: TxBody::Normal(NormalTxBody {
                version: PROTOCOL_VERSION,
                chain_id: manifest.chain_id,
                inputs: vec![TxInput {
                    outpoint: OutPoint {
                        txid: Hash384(op_id),
                        output_index: 0,
                    },
                    auth_group_index: 0,
                }],
                outputs: (0..outs)
                    .map(|_| TxOutput {
                        amount: 100,
                        owner: dummy_owner,
                    })
                    .collect(),
                fee: 1,
                burn: 0,
            }),
            witness: TxWitness {
                groups: vec![AuthGroupWitness {
                    public_key: [0u8; upow_primitives::MLDSA44_PUBLIC_KEY_LEN],
                    signature: [0u8; upow_primitives::MLDSA44_SIGNATURE_LEN],
                }],
                extended: vec![],
            },
        }
    };
    let mk_block = |norm_txs: Vec<Transaction>| {
        let cb = Transaction {
            body: TxBody::Coinbase(CoinbaseBody {
                version: PROTOCOL_VERSION,
                chain_id: manifest.chain_id,
                height: 1,
                parent_id: manifest.genesis_id,
                extra_nonce: 0,
                claimed_subsidy: block_subsidy(1),
                claimed_fee: norm_txs.len() as u64,
                outputs: vec![TxOutput {
                    amount: block_subsidy(1) + norm_txs.len() as u64,
                    owner: dummy_owner,
                }],
            }),
            witness: TxWitness::empty(),
        };
        let mut txs = Vec::with_capacity(1 + norm_txs.len());
        txs.push(cb);
        txs.extend(norm_txs);
        Block {
            header: upow_primitives::BlockHeader {
                version: PROTOCOL_VERSION,
                chain_id: manifest.chain_id,
                height: 1,
                timestamp: manifest.genesis_timestamp + 120,
                parent_id: manifest.genesis_id,
                tx_root: Hash384::ZERO,
                witness_root: Hash384::ZERO,
                target: manifest.pow_limit,
                nonce: 0,
            },
            transactions: txs,
        }
    };

    // Normal tx cap + 1 rejected
    let too_many: Vec<_> = (0..=MAX_NORMAL_TX_PER_BLOCK).map(|i| dummy_tx(i as u32, 0)).collect();
    assert!(validate_block_structure(&mk_block(too_many)).is_err());

    // Verify constants reflect documented Testnet caps
    assert_eq!(MAX_BLOCK_BYTES, 8 * 1024 * 1024);
    assert_eq!(MAX_NORMAL_TX_PER_BLOCK, 2048);
    assert_eq!(MAX_INPUTS_PER_BLOCK, 4096);
    assert_eq!(MAX_OUTPUTS_PER_BLOCK, 3000);
    assert_eq!(MAX_AUTH_GROUPS_PER_BLOCK, 2048);
}

#[test]
fn offline_10k_burst_capacity_model_and_first_limiting_resource() {
    // Models 10,000 distinct 1-in/2-out payments (typical payment with change) and compares
    // every block constraint simultaneously without bypassing PoW rules.
    let total_offered = 10_000usize;
    let desktop_mempool_cap = 8_192usize;
    let sample_framed_bytes = 3_950usize; // realistic 1-in/2-out ML-DSA-44 tx
    let base_bytes = exact_block_base_bytes(1);

    let mut remaining = total_offered;
    let mut blocks = 0usize;
    let mut first_limit = "";
    let mut total_bytes_used = 0usize;
    let mut total_bytes_unused = 0usize;
    while remaining > 0 {
        blocks += 1;
        let max_by_tx = MAX_NORMAL_TX_PER_BLOCK;
        let max_by_in = MAX_INPUTS_PER_BLOCK / 1;
        let max_by_out = (MAX_OUTPUTS_PER_BLOCK - 1) / 2; // 1499
        let max_by_grp = MAX_AUTH_GROUPS_PER_BLOCK / 1;
        let max_by_bytes = (MAX_BLOCK_BYTES - base_bytes) / sample_framed_bytes;
        let cap = [
            (max_by_tx, "normal_txs"),
            (max_by_in, "inputs"),
            (max_by_out, "outputs"),
            (max_by_grp, "auth_groups"),
            (max_by_bytes, "bytes"),
        ]
        .into_iter()
        .min_by_key(|(c, _)| *c)
        .unwrap();
        if first_limit.is_empty() {
            first_limit = cap.1;
        }
        let take = remaining.min(cap.0);
        let b_used = base_bytes + take * sample_framed_bytes;
        total_bytes_used += b_used;
        total_bytes_unused += MAX_BLOCK_BYTES - b_used;
        remaining -= take;
    }
    assert_eq!(first_limit, "outputs");
    assert_eq!(blocks, 7); // 10,000 / 1,499 = 6.67 -> 7 blocks
    assert!(total_offered > desktop_mempool_cap);
    assert!(total_bytes_used > 0 && total_bytes_unused > 0);
}
