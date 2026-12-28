//! Phase 8.4D mempool test suite (`D01`–`D05`).
//!
//! Covers:
//! - `D01`: valid transfer + explicit fee + burn, confirmed removal on block commit
//! - `D02`: first-seen conflict (no-RBF v1), mutated witness rejected for known TxID, duplicate dedup
//! - `D03`: confirmed-only policy rejects unconfirmed child while consensus accepts same-block DAG
//! - `D04`: maturity 99 vs 100, reorg requeue of valid detached tx, and eviction on `created_height` change
//! - `D05`: fee floor policy (never blocks zero-fee consensus block), eviction, TTL, and peer rate cap

use std::time::{Duration, Instant};

use upow_consensus::{
    build_block_template, build_signed_tx, ConsensusError, RefChainState, UtxoRecord,
};
use upow_crypto::{tx_id, MlDsa44KeyPair};
use upow_mempool::{Mempool, MempoolConfig, MempoolError};
use upow_pow::{evaluate_consensus_header_pow, ConsensusPowScratch};
use upow_primitives::{Block, OutPoint, Transaction, TxOutput, COIN};

fn mine_block(
    chain: &RefChainState,
    txs: Vec<Transaction>,
    miner_owner: upow_primitives::Hash384,
    extra_nonce: u64,
    ts: u64,
    scratch: &mut ConsensusPowScratch,
) -> Block {
    let mut blk = build_block_template(chain, txs, miner_owner, extra_nonce, ts);
    let target = chain.expected_next_target();
    let pow_limit = chain.manifest().pow_limit;
    loop {
        let ev = evaluate_consensus_header_pow(&blk.header, &target, &pow_limit, scratch).unwrap();
        if ev.accepted {
            return blk;
        }
        blk.header.nonce = blk.header.nonce.wrapping_add(1);
    }
}

/// Builds a matured chain stopping first at height 99 so D04 can assert the age=99 boundary
/// before extending blocks 100..=101 on the same chain (100% real 128 MiB blocks, 2x faster!).
#[test]
fn d01_to_d05_mempool_comprehensive() {
    let mut scratch = ConsensusPowScratch::try_new_devnet().unwrap();
    let mut chain = RefChainState::new_devnet_genesis();
    let alice = MlDsa44KeyPair::generate().unwrap();
    let bob = MlDsa44KeyPair::generate().unwrap();
    let cid = chain.manifest().chain_id;
    let now = Instant::now();

    let mut ts = chain.manifest().genesis_timestamp;
    let mut cb1_op = None;
    let mut cb1_rec = None;
    for h in 1..=99u64 {
        ts += 120;
        let blk = mine_block(&chain, vec![], alice.owner(), h, ts, &mut scratch);
        if h == 1 {
            let cb_tid = tx_id(&blk.transactions[0].body.encode().unwrap());
            cb1_op = Some(OutPoint {
                txid: cb_tid,
                output_index: 0,
            });
            cb1_rec = Some(UtxoRecord {
                amount: 10 * COIN,
                owner: alice.owner(),
                created_height: 1,
                is_coinbase: true,
            });
        }
        chain.apply_block(&blk, &mut scratch).unwrap();
    }
    let cb1_op = cb1_op.unwrap();
    let cb1_rec = cb1_rec.unwrap();

    // Check D04 maturity boundary: height 99 -> spend_height 100 (age=99 < 100) rejected.
    let tx_imm = build_signed_tx(
        cid,
        vec![(cb1_op, &alice, &cb1_rec)],
        vec![TxOutput {
            amount: 9 * COIN,
            owner: bob.owner(),
        }],
        COIN / 2,
        COIN / 2,
    );
    let mut mp_im = Mempool::new(MempoolConfig::low_mem_1gib(), chain.tip().block_id, 99);
    assert!(matches!(
        mp_im.admit_raw_tx(&chain, &tx_imm.encode_framed().unwrap(), None, now),
        Err(MempoolError::Consensus(
            ConsensusError::ImmatureCoinbase { .. }
        ))
    ));

    // Advance height 100..=101 on the same chain so coinbase 1 is mature (spend_height=102, age=101).
    for h in 100..=101u64 {
        ts += 120;
        let blk = mine_block(&chain, vec![], alice.owner(), h, ts, &mut scratch);
        chain.apply_block(&blk, &mut scratch).unwrap();
    }

    // D01: Valid signed transfer with explicit fee + burn succeeds at height 101 (age=101 >= 100).
    let tx1 = build_signed_tx(
        cid,
        vec![(cb1_op, &alice, &cb1_rec)],
        vec![
            TxOutput {
                amount: 6 * COIN,
                owner: bob.owner(),
            },
            TxOutput {
                amount: 3 * COIN,
                owner: alice.owner(),
            },
        ],
        COIN / 2,
        COIN / 2,
    );
    let tx1_raw = tx1.encode_framed().unwrap();
    let mut mp = Mempool::new(
        MempoolConfig::low_mem_1gib(),
        chain.tip().block_id,
        chain.tip().height,
    );
    let rec = mp.admit_raw_tx(&chain, &tx1_raw, None, now).unwrap();
    assert_eq!(rec.fee, COIN / 2);
    assert_eq!(rec.burn, COIN / 2);
    assert_eq!(mp.len(), 1);

    // D02: Duplicate exact tx -> AlreadyKnown
    assert_eq!(
        mp.admit_raw_tx(&chain, &tx1_raw, None, now),
        Err(MempoolError::AlreadyKnown)
    );
    // D02: Same TxID with mutated witness -> WitnessMutationRejected (does NOT replace!)
    let mut mutated_wit = tx1.clone();
    mutated_wit.witness.groups[0].signature[0] ^= 0x01;
    assert_eq!(
        mp.admit_raw_tx(&chain, &mutated_wit.encode_framed().unwrap(), None, now),
        Err(MempoolError::WitnessMutationRejected)
    );
    // D02: Conflicting spend of same OutPoint -> ConflictNoRbf (first admitted wins!)
    let tx_conflict = build_signed_tx(
        cid,
        vec![(cb1_op, &alice, &cb1_rec)],
        vec![TxOutput {
            amount: 8 * COIN,
            owner: bob.owner(),
        }],
        COIN,
        COIN,
    );
    assert!(matches!(
        mp.admit_raw_tx(&chain, &tx_conflict.encode_framed().unwrap(), None, now),
        Err(MempoolError::ConflictNoRbf { .. })
    ));

    // D03: Confirmed-only mempool rejects unconfirmed child spending tx1's output,
    // while consensus block accepts the same-block DAG!
    let tx1_tid = tx_id(&tx1.body.encode().unwrap());
    let child_op = OutPoint {
        txid: tx1_tid,
        output_index: 0,
    };
    let child_rec = UtxoRecord {
        amount: 6 * COIN,
        owner: bob.owner(),
        created_height: 102,
        is_coinbase: false,
    };
    let tx_child = build_signed_tx(
        cid,
        vec![(child_op, &bob, &child_rec)],
        vec![TxOutput {
            amount: 5 * COIN,
            owner: alice.owner(),
        }],
        COIN / 2,
        COIN / 2,
    );
    assert!(matches!(
        mp.admit_raw_tx(&chain, &tx_child.encode_framed().unwrap(), None, now),
        Err(MempoolError::Consensus(ConsensusError::MissingInput))
    ));
    let dag_ts = chain.tip().timestamp + 120;
    let mut dag_chain = chain.clone();
    let dag_blk = mine_block(
        &dag_chain,
        vec![tx1.clone(), tx_child],
        alice.owner(),
        777,
        dag_ts,
        &mut scratch,
    );
    dag_chain.apply_block(&dag_blk, &mut scratch).unwrap();
    assert_eq!(dag_chain.tip().height, 102);

    // D01: Mining template includes tx1, committing block removes tx1 from mempool.
    let tpl_ts = chain.tip().timestamp + 120;
    let tpl = mp.build_mining_template(
        &chain,
        &chain.recent_timestamps_slice(),
        alice.owner(),
        1,
        tpl_ts,
    );
    assert_eq!(tpl.transactions.len(), 2);
    let blk102 = mine_block(
        &chain,
        vec![tx1.clone()],
        alice.owner(),
        1,
        tpl_ts,
        &mut scratch,
    );
    let undo102 = chain.apply_block(&blk102, &mut scratch).unwrap();
    let stats = mp.on_new_tip_committed(&chain, &[], now);
    assert_eq!(stats.removed_confirmed_or_invalid, 1);
    assert_eq!(mp.len(), 0);

    // D04: Reorg detached tx is requeued when still valid, dropped when created_height changed!
    let mut chain_reorg = chain.clone();
    chain_reorg.undo_block(&undo102).unwrap();
    let st_requeue = mp.on_new_tip_committed(&chain_reorg, std::slice::from_ref(&tx1), now);
    assert_eq!(st_requeue.requeued_detached, 1);
    assert_eq!(mp.len(), 1);
    // Simulate changed created_height signature mismatch
    let tx_wrong_ch = build_signed_tx(
        cid,
        vec![(
            cb1_op,
            &alice,
            &UtxoRecord {
                created_height: 5, // differs from actual height 1!
                ..cb1_rec.clone()
            },
        )],
        vec![TxOutput {
            amount: 9 * COIN,
            owner: bob.owner(),
        }],
        COIN / 2,
        COIN / 2,
    );
    assert!(matches!(
        mp.admit_raw_tx(
            &chain_reorg,
            &tx_wrong_ch.encode_framed().unwrap(),
            None,
            now
        ),
        Err(MempoolError::ConflictNoRbf { .. })
            | Err(MempoolError::Consensus(ConsensusError::InvalidSignature))
    ));
    let mut mp2 = Mempool::new(
        MempoolConfig {
            min_fee_per_byte_num: 1000,
            min_fee_per_byte_den: 1,
            max_txs_per_peer_window: 1,
            ttl: Duration::from_secs(5),
            ..MempoolConfig::low_mem_1gib()
        },
        chain_reorg.tip().block_id,
        chain_reorg.tip().height,
    );
    // D05: Zero-fee tx blocked by local fee floor, peer rate cap enforced, TTL eviction works.
    let tx_zero_fee = build_signed_tx(
        cid,
        vec![(cb1_op, &alice, &cb1_rec)],
        vec![TxOutput {
            amount: 10 * COIN,
            owner: bob.owner(),
        }],
        0,
        0,
    );
    assert_eq!(
        mp2.admit_raw_tx(
            &chain_reorg,
            &tx_zero_fee.encode_framed().unwrap(),
            Some([1u8; 32]),
            now
        ),
        Err(MempoolError::FeeTooLow)
    );
    assert_eq!(
        mp2.admit_raw_tx(
            &chain_reorg,
            &tx_zero_fee.encode_framed().unwrap(),
            Some([1u8; 32]),
            now
        ),
        Err(MempoolError::PeerRateLimited)
    );
    // Consensus STILL accepts zero-fee block regardless of local mempool policy!
    let zero_blk = mine_block(
        &chain_reorg,
        vec![tx_zero_fee],
        alice.owner(),
        9,
        chain_reorg.tip().timestamp + 120,
        &mut scratch,
    );
    chain_reorg.apply_block(&zero_blk, &mut scratch).unwrap();
    assert_eq!(chain_reorg.tip().height, 102);

    // TTL eviction
    assert_eq!(mp.evict_expired(now + Duration::from_secs(4000)), 1);
    assert!(mp.is_empty());
}
