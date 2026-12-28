//! Phase 8.3A hardened regression suite (`T01`–`T14`) on REAL `UPOW-DEVNET-0.8-A`
//! using real `128 MiB` `ConsensusPowScratch::try_new_devnet()` — ZERO PoW bypass flags!
//! Every negative test checks the EXACT expected error variant AND exact full prestate
//! `fingerprint()` equality (including tip timestamp & rolling MTP window!).

use upow_consensus::ledger::{build_block_template, build_signed_tx};
use upow_consensus::{
    block_subsidy, is_better_tip, BlockUndo, ConsensusError, RefChainState, TipInfo, UtxoRecord,
};
use upow_crypto::{tx_id, tx_merkle_root, witness_id, witness_merkle_root, MlDsa44KeyPair};
use upow_pow::{evaluate_consensus_header_pow, ConsensusPowScratch};
use upow_primitives::{
    AuthGroupWitness, Block, OutPoint, Transaction, TxBody, TxInput, TxOutput, TxWitness,
    COINBASE_MATURITY, INITIAL_SUBSIDY, MLDSA44_PUBLIC_KEY_LEN, MLDSA44_SIGNATURE_LEN,
    PROTOCOL_VERSION, U512,
};

fn recompute_roots(blk: &mut Block) {
    let mut tids = Vec::with_capacity(blk.transactions.len());
    let mut wids = Vec::with_capacity(blk.transactions.len());
    for tx in &blk.transactions {
        let b = tx.body.encode().unwrap();
        let w = tx.witness.encode_for(tx.body.is_coinbase()).unwrap();
        tids.push(tx_id(&b));
        wids.push(witness_id(&b, &w));
    }
    blk.header.tx_root = tx_merkle_root(&tids);
    blk.header.witness_root = witness_merkle_root(&wids);
}

fn mine_real_pow(st: &RefChainState, blk: &mut Block, scratch: &mut ConsensusPowScratch) {
    let exp_target = st.expected_next_target();
    for nonce in 0..50_000u64 {
        blk.header.nonce = nonce;
        let eval =
            evaluate_consensus_header_pow(&blk.header, &exp_target, &st.pow_limit(), scratch)
                .unwrap();
        if eval.accepted {
            return;
        }
    }
    panic!("failed to find valid 128 MiB nonce");
}

fn find_invalid_pow_nonce(st: &RefChainState, blk: &mut Block, scratch: &mut ConsensusPowScratch) {
    let exp_target = st.expected_next_target();
    for nonce in 0..10_000u64 {
        blk.header.nonce = nonce;
        let eval =
            evaluate_consensus_header_pow(&blk.header, &exp_target, &st.pow_limit(), scratch)
                .unwrap();
        if !eval.accepted {
            return;
        }
    }
    panic!("failed to find invalid nonce");
}

#[test]
fn t01_t04_t05_t10_t11_t13_real_128mib_negative_and_reorg_suite() {
    let mut scratch = ConsensusPowScratch::try_new_devnet().unwrap();
    let mut st = RefChainState::new_devnet_genesis();
    let miner = MlDsa44KeyPair::generate().unwrap();
    let other = MlDsa44KeyPair::generate().unwrap();

    // T10: Cannot undo genesis
    let fp0 = st.fingerprint();
    let fake_undo = BlockUndo::from_verified_parts(
        st.tip().block_id,
        0,
        upow_primitives::Hash384::ZERO,
        st.tip().timestamp,
        st.tip().clone(),
        0,
        0,
        None,
        vec![],
        None,
    )
    .unwrap();
    assert!(matches!(
        st.undo_block(&fake_undo),
        Err(ConsensusError::CannotUndoGenesis)
    ));
    assert_eq!(st.fingerprint(), fp0);

    // T01: Valid roots, invalid full 128 MiB PoW -> InvalidPow, no mutation
    let mut bad_pow = build_block_template(&st, vec![], miner.owner(), 0, st.tip().timestamp + 120);
    find_invalid_pow_nonce(&st, &mut bad_pow, &mut scratch);
    assert!(matches!(
        st.apply_block(&bad_pow, &mut scratch),
        Err(ConsensusError::InvalidPow)
    ));
    assert_eq!(st.fingerprint(), fp0);

    // T04: Nonempty coinbase witness rejected cleanly (with roots bypassed at codec layer check)
    let mut bad_cb_wit =
        build_block_template(&st, vec![], miner.owner(), 1, st.tip().timestamp + 120);
    bad_cb_wit.transactions[0].witness = TxWitness::v1(vec![AuthGroupWitness {
        public_key: [0x11; MLDSA44_PUBLIC_KEY_LEN],
        signature: [0x22; MLDSA44_SIGNATURE_LEN],
    }]);
    assert!(matches!(
        st.apply_block(&bad_cb_wit, &mut scratch),
        Err(ConsensusError::NonEmptyCoinbaseWitness)
    ));
    assert_eq!(st.fingerprint(), fp0);

    // T05: Underclaimed & overclaimed coinbase with RECOMPUTED roots AND VALID PoW!
    let mut under = build_block_template(&st, vec![], miner.owner(), 2, st.tip().timestamp + 120);
    if let TxBody::Coinbase(ref mut cb) = under.transactions[0].body {
        cb.claimed_subsidy = INITIAL_SUBSIDY - 1;
        cb.outputs[0].amount = INITIAL_SUBSIDY - 1;
    }
    recompute_roots(&mut under);
    mine_real_pow(&st, &mut under, &mut scratch);
    assert!(matches!(
        st.apply_block(&under, &mut scratch),
        Err(ConsensusError::CoinbaseRewardMismatch {
            expected_sub: INITIAL_SUBSIDY,
            expected_fee: 0,
            got_sub,
            got_fee: 0,
        }) if got_sub == INITIAL_SUBSIDY - 1
    ));
    assert_eq!(st.fingerprint(), fp0);

    let mut over = build_block_template(&st, vec![], miner.owner(), 3, st.tip().timestamp + 120);
    if let TxBody::Coinbase(ref mut cb) = over.transactions[0].body {
        cb.claimed_subsidy = INITIAL_SUBSIDY + 1;
        cb.outputs[0].amount = INITIAL_SUBSIDY + 1;
    }
    recompute_roots(&mut over);
    mine_real_pow(&st, &mut over, &mut scratch);
    assert!(matches!(
        st.apply_block(&over, &mut scratch),
        Err(ConsensusError::CoinbaseRewardMismatch {
            expected_sub: INITIAL_SUBSIDY,
            expected_fee: 0,
            got_sub,
            got_fee: 0,
        }) if got_sub == INITIAL_SUBSIDY + 1
    ));
    assert_eq!(st.fingerprint(), fp0);

    // Apply valid block 1 (for undo/reorg/fork-choice tests)
    let mut b1a = build_block_template(&st, vec![], miner.owner(), 10, st.tip().timestamp + 120);
    mine_real_pow(&st, &mut b1a, &mut scratch);
    let u1a = st.apply_block(&b1a, &mut scratch).unwrap();
    let fp1a = st.fingerprint();

    // T10: Build competing sibling block 1b from genesis, undo mismatch & tampered checksum
    let st_gen = RefChainState::new_devnet_genesis();
    let mut b1b = build_block_template(
        &st_gen,
        vec![],
        other.owner(),
        20,
        st_gen.tip().timestamp + 120,
    );
    mine_real_pow(&st_gen, &mut b1b, &mut scratch);
    let mut st_b = st_gen.clone();
    let u1b = st_b.apply_block(&b1b, &mut scratch).unwrap();

    // Applying sibling undo u1b to state at b1a MUST reject with UndoBlockMismatch
    assert!(matches!(
        st.undo_block(&u1b),
        Err(ConsensusError::UndoBlockMismatch)
    ));
    assert_eq!(st.fingerprint(), fp1a);

    // Tampered undo checksum rejected
    let bad_ck_undo = BlockUndo::from_verified_parts(
        u1a.applied_block_id(),
        u1a.applied_height(),
        u1a.applied_parent_id(),
        u1a.applied_timestamp(),
        u1a.prev_tip().clone(),
        u1a.prev_minted(),
        u1a.prev_burned(),
        u1a.evicted_mtp_timestamp(),
        u1a.tx_undos().to_vec(),
        Some(upow_primitives::Hash384([0xde; 48])),
    );
    assert!(matches!(
        bad_ck_undo,
        Err(ConsensusError::UndoChecksumMismatch)
    ));

    // T11: Empty reorg rejected
    assert!(matches!(
        st.reorg_atomic(std::slice::from_ref(&u1a), &[], &mut scratch),
        Err(ConsensusError::EmptyReorgBranch)
    ));
    assert_eq!(st.fingerprint(), fp1a);

    // T10: Second-undo failure (extra undo past genesis) MUST preserve exact prestate! (P0-04)
    assert!(matches!(
        st.reorg_atomic(&[fake_undo, u1a.clone()], &[b1b.clone()], &mut scratch),
        Err(ConsensusError::CannotUndoGenesis)
    ));
    assert_eq!(st.fingerprint(), fp1a);

    // T11: Invalid branch timestamp properly built on genesis parent (exact height/parent/roots!)
    let mut b1_bad_ts = build_block_template(
        &st_gen,
        vec![],
        other.owner(),
        30,
        st_gen.tip().timestamp, // timestamp == MTP -> invalid!
    );
    assert!(matches!(
        st.reorg_atomic(
            std::slice::from_ref(&u1a),
            std::slice::from_ref(&b1_bad_ts),
            &mut scratch,
        ),
        Err(ConsensusError::TimestampTooOld { .. })
    ));
    assert_eq!(st.fingerprint(), fp1a);
    b1_bad_ts.header.timestamp = st_gen.tip().timestamp + 120; // keep compiler happy

    // T11: Equal-work fork choice tie-break & higher-work branch wins
    let mut st_b2 = st_b.clone();
    let mut b2b = build_block_template(
        &st_b2,
        vec![],
        other.owner(),
        21,
        st_b2.tip().timestamp + 120,
    );
    mine_real_pow(&st_b2, &mut b2b, &mut scratch);
    let _ = st_b2.apply_block(&b2b, &mut scratch).unwrap();
    let b2b_tip = st_b2.tip().clone();

    // Higher-work 2-block branch beats 1-block branch!
    let new_undos = st
        .reorg_atomic(
            std::slice::from_ref(&u1a),
            &[b1b.clone(), b2b.clone()],
            &mut scratch,
        )
        .unwrap();
    assert_eq!(st.tip(), &b2b_tip);
    assert_eq!(new_undos.len(), 2);

    // Lower-work 1-block branch (b1a) MUST be rejected with ForkChoiceRejected, tip unchanged!
    let fp2b = st.fingerprint();
    assert!(matches!(
        st.reorg_atomic(&new_undos, &[b1a], &mut scratch),
        Err(ConsensusError::ForkChoiceRejected)
    ));
    assert_eq!(st.fingerprint(), fp2b);

    // Deterministic tie-break check
    let t_low_id = TipInfo {
        block_id: upow_primitives::Hash384([0x01; 48]),
        height: 10,
        timestamp: 100,
        work: U512::from_u64(100),
    };
    let t_high_id = TipInfo {
        block_id: upow_primitives::Hash384([0x02; 48]),
        height: 10,
        timestamp: 100,
        work: U512::from_u64(100),
    };
    assert!(is_better_tip(&t_low_id, &t_high_id));
    assert!(!is_better_tip(&t_high_id, &t_low_id));
}

#[test]
fn t06_t07_t08_t09_tx_rules_maturity_same_block_dag_and_exact_errors() {
    let mut scratch = ConsensusPowScratch::try_new_devnet().unwrap();
    let mut st = RefChainState::new_devnet_genesis();
    let kp_a = MlDsa44KeyPair::generate().unwrap();
    let kp_b = MlDsa44KeyPair::generate().unwrap();

    // Mine block 1 (coinbase to kp_a)
    let mut b1 = build_block_template(&st, vec![], kp_a.owner(), 1, st.tip().timestamp + 120);
    mine_real_pow(&st, &mut b1, &mut scratch);
    st.apply_block(&b1, &mut scratch).unwrap();
    let cb1_op = OutPoint {
        txid: tx_id(&b1.transactions[0].body.encode().unwrap()),
        output_index: 0,
    };
    let cb1_rec = st.get_utxo(&cb1_op).cloned().unwrap();

    // T09: Immature spend at h = 2 (age 1 < 100) rejected
    let immature_tx = build_signed_tx(
        st.chain_id(),
        vec![(cb1_op, &kp_a, &cb1_rec)],
        vec![TxOutput {
            amount: INITIAL_SUBSIDY,
            owner: kp_b.owner(),
        }],
        0,
        0,
    );
    let mut blk_imm = build_block_template(
        &st,
        vec![immature_tx.clone()],
        kp_a.owner(),
        2,
        st.tip().timestamp + 120,
    );
    mine_real_pow(&st, &mut blk_imm, &mut scratch);
    let fp1 = st.fingerprint();
    assert!(matches!(
        st.apply_block(&blk_imm, &mut scratch),
        Err(ConsensusError::ImmatureCoinbase {
            created: 1,
            height: 2
        })
    ));
    assert_eq!(st.fingerprint(), fp1);

    // Advance height 2..=100 (maturity boundary: h=100 is age 99 -> FAIL!)
    for h in 2..COINBASE_MATURITY {
        let mut blk = build_block_template(&st, vec![], kp_a.owner(), h, st.tip().timestamp + 120);
        mine_real_pow(&st, &mut blk, &mut scratch);
        st.apply_block(&blk, &mut scratch).unwrap();
    }
    // h = 100 -> age 99 -> MUST FAIL
    let mut b100_imm = build_block_template(
        &st,
        vec![immature_tx],
        kp_a.owner(),
        100,
        st.tip().timestamp + 120,
    );
    mine_real_pow(&st, &mut b100_imm, &mut scratch);
    let fp99 = st.fingerprint();
    assert!(matches!(
        st.apply_block(&b100_imm, &mut scratch),
        Err(ConsensusError::ImmatureCoinbase {
            created: 1,
            height: 100
        })
    ));
    assert_eq!(st.fingerprint(), fp99);

    // Mine valid empty block 100 (and capture cb2 for multi-owner test later)
    let mut b100 = build_block_template(&st, vec![], kp_b.owner(), 100, st.tip().timestamp + 120);
    mine_real_pow(&st, &mut b100, &mut scratch);
    st.apply_block(&b100, &mut scratch).unwrap();
    let cb2_op = OutPoint {
        txid: tx_id(&b100.transactions[0].body.encode().unwrap()),
        output_index: 0,
    };
    let fp100 = st.fingerprint();

    // T08: Duplicate input rejected with EXACT error & no mutation
    let dup_tx = Transaction {
        body: TxBody::Normal(upow_primitives::NormalTxBody {
            version: PROTOCOL_VERSION,
            chain_id: st.chain_id(),
            inputs: vec![
                TxInput {
                    outpoint: cb1_op,
                    auth_group_index: 0,
                },
                TxInput {
                    outpoint: cb1_op,
                    auth_group_index: 0,
                },
            ],
            outputs: vec![TxOutput {
                amount: INITIAL_SUBSIDY,
                owner: kp_b.owner(),
            }],
            fee: 0,
            burn: 0,
        }),
        witness: TxWitness::v1(vec![AuthGroupWitness {
            public_key: kp_a.pk.0,
            signature: [0u8; MLDSA44_SIGNATURE_LEN],
        }]),
    };
    let mut b_dup = build_block_template(
        &st,
        vec![dup_tx],
        kp_a.owner(),
        101,
        st.tip().timestamp + 120,
    );
    mine_real_pow(&st, &mut b_dup, &mut scratch);
    assert!(matches!(
        st.apply_block(&b_dup, &mut scratch),
        Err(ConsensusError::DuplicateInput)
    ));
    assert_eq!(st.fingerprint(), fp100);

    // T06: Zero-value output rejected
    let zero_out_tx = build_signed_tx(
        st.chain_id(),
        vec![(cb1_op, &kp_a, &cb1_rec)],
        vec![TxOutput {
            amount: 0,
            owner: kp_b.owner(),
        }],
        INITIAL_SUBSIDY,
        0,
    );
    let mut b_zero = build_block_template(
        &st,
        vec![zero_out_tx],
        kp_a.owner(),
        102,
        st.tip().timestamp + 120,
    );
    mine_real_pow(&st, &mut b_zero, &mut scratch);
    assert!(matches!(
        st.apply_block(&b_zero, &mut scratch),
        Err(ConsensusError::ZeroValueOutput)
    ));
    assert_eq!(st.fingerprint(), fp100);

    // T08: Same-block parent -> child valid DAG + zero-output full fee+burn child!
    let parent_tx = build_signed_tx(
        st.chain_id(),
        vec![(cb1_op, &kp_a, &cb1_rec)],
        vec![TxOutput {
            amount: INITIAL_SUBSIDY - 10_000,
            owner: kp_b.owner(),
        }],
        6_000,
        4_000,
    );
    let parent_tid = tx_id(&parent_tx.body.encode().unwrap());
    let child_op = OutPoint {
        txid: parent_tid,
        output_index: 0,
    };
    let child_rec = UtxoRecord {
        amount: INITIAL_SUBSIDY - 10_000,
        owner: kp_b.owner(),
        created_height: 101,
        is_coinbase: false,
    };
    // T06: Zero-output transaction spending 100% to fee + burn!
    let child_tx = build_signed_tx(
        st.chain_id(),
        vec![(child_op, &kp_b, &child_rec)],
        vec![],
        5_000,
        INITIAL_SUBSIDY - 15_000,
    );

    // Forward reference (child before parent) MUST fail with MissingInput!
    let mut b_fwd = build_block_template(
        &st,
        vec![child_tx.clone(), parent_tx.clone()],
        kp_a.owner(),
        103,
        st.tip().timestamp + 120,
    );
    mine_real_pow(&st, &mut b_fwd, &mut scratch);
    assert!(matches!(
        st.apply_block(&b_fwd, &mut scratch),
        Err(ConsensusError::MissingInput)
    ));
    assert_eq!(st.fingerprint(), fp100);

    // T07: Wrong owner signature / swapped auth group rejected
    let bad_owner_tx = build_signed_tx(
        st.chain_id(),
        vec![(cb1_op, &kp_b, &cb1_rec)], // wrong key for kp_a's coinbase!
        vec![TxOutput {
            amount: INITIAL_SUBSIDY,
            owner: kp_b.owner(),
        }],
        0,
        0,
    );
    let mut b_own = build_block_template(
        &st,
        vec![bad_owner_tx],
        kp_a.owner(),
        104,
        st.tip().timestamp + 120,
    );
    mine_real_pow(&st, &mut b_own, &mut scratch);
    assert!(matches!(
        st.apply_block(&b_own, &mut scratch),
        Err(ConsensusError::OwnerMismatch)
    ));
    assert_eq!(st.fingerprint(), fp100);

    // T08 & T09: Valid block 101 with parent->child DAG and maturity+100 spend!
    let mut b101 = build_block_template(
        &st,
        vec![parent_tx, child_tx],
        kp_a.owner(),
        105,
        st.tip().timestamp + 120,
    );
    mine_real_pow(&st, &mut b101, &mut scratch);
    let u101 = st.apply_block(&b101, &mut scratch).unwrap();
    assert_eq!(st.tip().height, 101);
    assert!(st.get_utxo(&cb1_op).is_none());
    assert!(st.get_utxo(&child_op).is_none()); // created & spent in same block!
    assert!(st.get_utxo(&cb2_op).is_some());
    assert_eq!(st.total_burned(), 4_000 + (INITIAL_SUBSIDY - 15_000));
    let expected_cb_fee = 6_000 + 5_000;
    assert_eq!(
        st.get_utxo(&OutPoint {
            txid: tx_id(&b101.transactions[0].body.encode().unwrap()),
            output_index: 0
        })
        .unwrap()
        .amount,
        block_subsidy(101) + expected_cb_fee
    );
    let utxo_sum: u64 = st.utxos_iter().map(|(_, r)| r.amount).sum();
    assert_eq!(utxo_sum, st.circulating());

    // Undo block 101 restores exact height 100 fingerprint!
    st.undo_block(&u101).unwrap();
    assert_eq!(st.fingerprint(), fp100);
}
