//! End-to-end integration tests for `TX_VERSION_V2` L1 contract primitives and Post-Quantum
//! Lightning L2 Payment Channels on real `RefChainState` (using `sim_harness` so tests run fast):
//! 1. Absolute (CLTV) & relative (CSV) block-height timelocks
//! 2. Canonical sorted `k-of-n` ML-DSA-44 multisig (`2-of-3`, `3-of-5`, weight & negative guards)
//! 3. Cross-chain `HTLC` Atomic Swaps (`SHA-256` Bitcoin/ETH-compatible + `SHA3-256`)
//! 4. Lightning L2 Channel: 100 instant off-chain payments + 1-tx cooperative close
//! 5. Lightning L2 Channel: honest force-close respecting `csv_delay_blocks`
//! 6. Lightning L2 Channel: cheater broadcasts revoked state -> instant penalty justice sweep!

use upow_consensus::sim_harness::{sim_chain_id, sim_manifest};
use upow_consensus::{
    build_block_template, build_signed_tx, validate_normal_tx_against_view, AtomicSwapHtlc,
    ChannelConfig, ChannelSide, ConsensusError, LightningChannel, MultisigPolicy, RefChainState,
    TimelockContract,
};
use upow_crypto::{hashlock_digest, sha256, tx_id, MlDsa44KeyPair};
use upow_primitives::{
    ByteReader, ExtendedAuthGroup, Hash384, OutPoint, Transaction, TxOutput, COINBASE_MATURITY,
    HASHLOCK_ALG_SHA256, HASHLOCK_ALG_SHA3_256, INITIAL_SUBSIDY, LOCK_MODE_ABSOLUTE_HEIGHT,
    LOCK_MODE_RELATIVE_HEIGHT,
};

fn new_sim_state() -> RefChainState {
    RefChainState::new_from_manifest(sim_manifest())
}

fn apply_sim(st: &mut RefChainState, miner_owner: Hash384, txs: Vec<Transaction>) {
    let ts = st.tip().timestamp + 120;
    let blk = build_block_template(st, txs, miner_owner, 0, ts);
    st.apply_block_for_sim_harness_only(&blk).expect("apply sim block");
}

fn mine_empty_blocks(st: &mut RefChainState, miner_owner: Hash384, count: u64) {
    for i in 0..count {
        let ts = st.tip().timestamp + 120;
        let blk = build_block_template(st, vec![], miner_owner, i, ts);
        st.apply_block_for_sim_harness_only(&blk).expect("apply empty sim block");
    }
}

fn fund_utxo(
    st: &mut RefChainState,
    miner: &MlDsa44KeyPair,
    owner: Hash384,
    amount: u64,
    fee: u64,
) -> (OutPoint, u64) {
    let mut best_cb: Option<(OutPoint, upow_consensus::UtxoRecord)> = None;
    for (op, rec) in st.utxos_iter() {
        let mature = !rec.is_coinbase || st.tip().height + 1 >= rec.created_height + COINBASE_MATURITY;
        if rec.owner == miner.owner() && mature && rec.amount >= amount + fee {
            best_cb = Some((*op, rec.clone()));
            break;
        }
    }
    let (op, rec) = best_cb.expect("mature spendable coinbase");
    let change = rec.amount - amount - fee;
    let mut outs = vec![TxOutput { amount, owner }];
    if change > 0 {
        outs.push(TxOutput {
            amount: change,
            owner: miner.owner(),
        });
    }
    let tx = build_signed_tx(sim_chain_id(), vec![(op, miner, &rec)], outs, fee, 0);
    let tid = tx_id(&tx.body.encode().unwrap());
    apply_sim(st, miner.owner(), vec![tx]);
    (
        OutPoint {
            txid: tid,
            output_index: 0,
        },
        st.tip().height,
    )
}

#[test]
fn timelock_absolute_and_relative_block_height_enforcement() {
    let miner = MlDsa44KeyPair::generate().unwrap();
    let alice = MlDsa44KeyPair::generate().unwrap();
    let bob = MlDsa44KeyPair::generate().unwrap();
    let mut st = new_sim_state();
    mine_empty_blocks(&mut st, miner.owner(), COINBASE_MATURITY + 2);

    // 1. Absolute height CLTV
    let unlock_h = st.tip().height + 5;
    let cltv = TimelockContract::absolute(unlock_h, alice.owner()).unwrap();
    let (op, _) = fund_utxo(&mut st, &miner, cltv.owner(), 100_000, 1_000);
    let utxo = st.get_utxo(&op).unwrap();
    let spend = cltv
        .build_spend_tx(
            sim_chain_id(),
            op,
            &utxo,
            &alice,
            vec![TxOutput {
                amount: 99_000,
                owner: bob.owner(),
            }],
            1_000,
            0,
        )
        .unwrap();

    // Wire roundtrip check
    let enc = spend.encode_framed().unwrap();
    assert_eq!(
        Transaction::decode_from_reader(&mut ByteReader::new(&enc)).unwrap(),
        spend
    );

    // Must fail before unlock_h
    assert!(matches!(
        validate_normal_tx_against_view(&st, &spend, unlock_h - 1),
        Err(ConsensusError::TimelockNotReached { required, current })
            if required == unlock_h && current == unlock_h - 1
    ));

    // Wrong signer fails owner check
    let wrong = cltv
        .build_spend_tx(
            sim_chain_id(),
            op,
            &utxo,
            &bob,
            vec![TxOutput {
                amount: 99_000,
                owner: bob.owner(),
            }],
            1_000,
            0,
        )
        .unwrap();
    assert!(matches!(
        validate_normal_tx_against_view(&st, &wrong, unlock_h),
        Err(ConsensusError::OwnerMismatch)
    ));

    // Advance to exact unlock_h and mine successfully
    let gap = unlock_h - st.tip().height - 1;
    mine_empty_blocks(&mut st, miner.owner(), gap);
    assert_eq!(st.tip().height + 1, unlock_h);
    apply_sim(&mut st, miner.owner(), vec![spend]);

    // 2. Relative height CSV
    let csv = TimelockContract::relative(4, alice.owner()).unwrap();
    let (op2, created_h) = fund_utxo(&mut st, &miner, csv.owner(), 100_000, 1_000);
    let utxo2 = st.get_utxo(&op2).unwrap();
    let spend2 = csv
        .build_spend_tx(
            sim_chain_id(),
            op2,
            &utxo2,
            &alice,
            vec![TxOutput {
                amount: 99_000,
                owner: bob.owner(),
            }],
            1_000,
            0,
        )
        .unwrap();
    assert!(matches!(
        validate_normal_tx_against_view(&st, &spend2, created_h + 3),
        Err(ConsensusError::RelativeTimelockNotReached {
            required: 4,
            age: 3
        })
    ));
    mine_empty_blocks(&mut st, miner.owner(), 3);
    apply_sim(&mut st, miner.owner(), vec![spend2]);
}

#[test]
fn multisig_k_of_n_canonical_and_security_guards() {
    let miner = MlDsa44KeyPair::generate().unwrap();
    let k1 = MlDsa44KeyPair::generate().unwrap();
    let k2 = MlDsa44KeyPair::generate().unwrap();
    let k3 = MlDsa44KeyPair::generate().unwrap();
    let k4 = MlDsa44KeyPair::generate().unwrap();
    let k5 = MlDsa44KeyPair::generate().unwrap();
    let outsider = MlDsa44KeyPair::generate().unwrap();
    let mut st = new_sim_state();
    mine_empty_blocks(&mut st, miner.owner(), COINBASE_MATURITY + 2);

    // 2-of-3 (created from unsorted owners -> canonical order)
    let ms23 = MultisigPolicy::new(2, vec![k3.owner(), k1.owner(), k2.owner()]).unwrap();
    let (op, _) = fund_utxo(&mut st, &miner, ms23.owner(), 200_000, 1_000);
    let utxo = st.get_utxo(&op).unwrap();

    // Only 1 signer rejected
    assert!(ms23
        .build_spend_tx(
            sim_chain_id(),
            op,
            &utxo,
            &[&k1],
            vec![TxOutput {
                amount: 199_000,
                owner: outsider.owner()
            }],
            1_000,
            0,
        )
        .is_err());

    // Duplicate signer rejected
    assert!(ms23
        .build_spend_tx(
            sim_chain_id(),
            op,
            &utxo,
            &[&k1, &k1],
            vec![TxOutput {
                amount: 199_000,
                owner: outsider.owner()
            }],
            1_000,
            0,
        )
        .is_err());

    // Outsider rejected
    assert!(ms23
        .build_spend_tx(
            sim_chain_id(),
            op,
            &utxo,
            &[&k1, &outsider],
            vec![TxOutput {
                amount: 199_000,
                owner: outsider.owner()
            }],
            1_000,
            0,
        )
        .is_err());

    // Valid 2-of-3 signed in reverse order -> builder sorts canonically
    let spend23 = ms23
        .build_spend_tx(
            sim_chain_id(),
            op,
            &utxo,
            &[&k3, &k1],
            vec![TxOutput {
                amount: 199_000,
                owner: outsider.owner(),
            }],
            1_000,
            0,
        )
        .unwrap();
    assert_eq!(spend23.witness.extended[0].signature_weight(), 2);
    apply_sim(&mut st, miner.owner(), vec![spend23]);

    // 3-of-5 succeeds cleanly
    let ms35 =
        MultisigPolicy::new(3, vec![k1.owner(), k2.owner(), k3.owner(), k4.owner(), k5.owner()])
            .unwrap();
    let (op5, _) = fund_utxo(&mut st, &miner, ms35.owner(), 200_000, 1_000);
    let utxo5 = st.get_utxo(&op5).unwrap();
    let spend35 = ms35
        .build_spend_tx(
            sim_chain_id(),
            op5,
            &utxo5,
            &[&k5, &k2, &k4],
            vec![TxOutput {
                amount: 199_000,
                owner: outsider.owner(),
            }],
            1_000,
            0,
        )
        .unwrap();
    assert_eq!(spend35.witness.extended[0].signature_weight(), 3);
    apply_sim(&mut st, miner.owner(), vec![spend35]);
}

#[test]
fn atomic_swap_htlc_sha256_and_sha3_256_claim_and_refund() {
    let miner = MlDsa44KeyPair::generate().unwrap();
    let alice = MlDsa44KeyPair::generate().unwrap();
    let bob = MlDsa44KeyPair::generate().unwrap();
    let mut st = new_sim_state();
    mine_empty_blocks(&mut st, miner.owner(), COINBASE_MATURITY + 2);

    // 1. Bitcoin/ETH-compatible SHA-256 HTLC claimed by Bob with secret preimage
    let secret = [0x5au8; 32];
    let wrong_secret = [0x5bu8; 32];
    let hashlock256 = sha256(&secret);
    let htlc_claim = AtomicSwapHtlc::new_sha256(
        hashlock256,
        bob.owner(),
        alice.owner(),
        LOCK_MODE_ABSOLUTE_HEIGHT,
        st.tip().height + 10,
    )
    .unwrap();
    let (op1, _) = fund_utxo(&mut st, &miner, htlc_claim.owner(), 500_000, 1_000);
    let utxo1 = st.get_utxo(&op1).unwrap();

    // Wrong preimage yields different owner commitment -> rejected!
    let bad_claim = htlc_claim
        .build_claim_tx(
            sim_chain_id(),
            op1,
            &utxo1,
            wrong_secret,
            &bob,
            vec![TxOutput {
                amount: 499_000,
                owner: bob.owner(),
            }],
            1_000,
        )
        .unwrap();
    assert!(matches!(
        validate_normal_tx_against_view(&st, &bad_claim, st.tip().height + 1),
        Err(ConsensusError::OwnerMismatch)
    ));

    // Early refund by Alice rejected!
    let early_refund = htlc_claim
        .build_refund_tx(
            sim_chain_id(),
            op1,
            &utxo1,
            &alice,
            vec![TxOutput {
                amount: 499_000,
                owner: alice.owner(),
            }],
            1_000,
        )
        .unwrap();
    assert!(matches!(
        validate_normal_tx_against_view(&st, &early_refund, st.tip().height + 1),
        Err(ConsensusError::TimelockNotReached { .. })
    ));

    // Valid SHA-256 claim succeeds immediately before timeout!
    let claim_tx = htlc_claim
        .build_claim_tx(
            sim_chain_id(),
            op1,
            &utxo1,
            secret,
            &bob,
            vec![TxOutput {
                amount: 499_000,
                owner: bob.owner(),
            }],
            1_000,
        )
        .unwrap();
    apply_sim(&mut st, miner.owner(), vec![claim_tx]);

    // 2. SHA3-256 HTLC refunded to Alice after relative timeout
    let h3 = hashlock_digest(HASHLOCK_ALG_SHA3_256, &secret).unwrap();
    let htlc_ref = AtomicSwapHtlc::new_sha3_256(
        h3,
        bob.owner(),
        alice.owner(),
        LOCK_MODE_RELATIVE_HEIGHT,
        3,
    )
    .unwrap();
    assert_eq!(htlc_ref.hash_alg, HASHLOCK_ALG_SHA3_256);
    assert_eq!(htlc_claim.hash_alg, HASHLOCK_ALG_SHA256);
    let (op2, ch2) = fund_utxo(&mut st, &miner, htlc_ref.owner(), 300_000, 1_000);
    let utxo2 = st.get_utxo(&op2).unwrap();
    let refund_tx = htlc_ref
        .build_refund_tx(
            sim_chain_id(),
            op2,
            &utxo2,
            &alice,
            vec![TxOutput {
                amount: 299_000,
                owner: alice.owner(),
            }],
            1_000,
        )
        .unwrap();
    assert!(matches!(
        validate_normal_tx_against_view(&st, &refund_tx, ch2 + 2),
        Err(ConsensusError::RelativeTimelockNotReached {
            required: 3,
            age: 2
        })
    ));
    mine_empty_blocks(&mut st, miner.owner(), 2);
    apply_sim(&mut st, miner.owner(), vec![refund_tx]);
}

#[test]
fn lightning_l2_channel_100_offchain_payments_and_cooperative_close() {
    let miner = MlDsa44KeyPair::generate().unwrap();
    let alice = MlDsa44KeyPair::generate().unwrap();
    let bob = MlDsa44KeyPair::generate().unwrap();
    let mut st = new_sim_state();
    mine_empty_blocks(&mut st, miner.owner(), COINBASE_MATURITY + 2);

    let (coin_op, _) = fund_utxo(&mut st, &miner, alice.owner(), INITIAL_SUBSIDY / 2, 1_000);
    let coin_utxo = st.get_utxo(&coin_op).unwrap();

    let cfg = ChannelConfig {
        chain_id: sim_chain_id(),
        alice_owner: alice.owner(),
        bob_owner: bob.owner(),
        capacity: 1_000_000,
        csv_delay_blocks: 6,
        commitment_fee: 1_000,
    };
    let (mut ch, funding_tx) = LightningChannel::open(
        cfg,
        coin_op,
        &coin_utxo,
        &alice,
        1_000,
        st.tip().height + 1,
        900_000,
        &alice,
        &bob,
    )
    .unwrap();
    apply_sim(&mut st, miner.owner(), vec![funding_tx]);

    // Execute 100 instant off-chain L2 payments with ZERO L1 transactions!
    let height_after_fund = st.tip().height;
    for i in 0..100u64 {
        if i % 3 == 0 {
            ch.pay(ChannelSide::Bob, 1_000, &alice, &bob).unwrap();
        } else {
            ch.pay(ChannelSide::Alice, 2_000, &alice, &bob).unwrap();
        }
    }
    assert_eq!(ch.state_num, 100);
    assert_eq!(st.tip().height, height_after_fund);
    // 34 Bob->Alice (1,000) and 66 Alice->Bob (2,000) => net Alice -> Bob = 98,000
    assert_eq!(ch.alice_balance, 802_000);
    assert_eq!(ch.bob_balance, 197_000);

    // Cooperative close settles all 100 L2 payments in ONE L1 transaction!
    let close_tx = ch.cooperative_close(&alice, &bob, 1_000).unwrap();
    let c_tid = tx_id(&close_tx.body.encode().unwrap());
    apply_sim(&mut st, miner.owner(), vec![close_tx]);

    assert_eq!(
        st.get_utxo(&OutPoint {
            txid: c_tid,
            output_index: 0
        })
        .unwrap()
        .amount,
        802_000
    );
    assert_eq!(
        st.get_utxo(&OutPoint {
            txid: c_tid,
            output_index: 1
        })
        .unwrap()
        .amount,
        197_000
    );
}

#[test]
fn lightning_l2_channel_honest_force_close_csv_delay() {
    let miner = MlDsa44KeyPair::generate().unwrap();
    let alice = MlDsa44KeyPair::generate().unwrap();
    let bob = MlDsa44KeyPair::generate().unwrap();
    let mut st = new_sim_state();
    mine_empty_blocks(&mut st, miner.owner(), COINBASE_MATURITY + 2);

    let (coin_op, _) = fund_utxo(&mut st, &miner, alice.owner(), INITIAL_SUBSIDY / 2, 1_000);
    let coin_utxo = st.get_utxo(&coin_op).unwrap();
    let cfg = ChannelConfig {
        chain_id: sim_chain_id(),
        alice_owner: alice.owner(),
        bob_owner: bob.owner(),
        capacity: 500_000,
        csv_delay_blocks: 5,
        commitment_fee: 1_000,
    };
    let (mut ch, funding_tx) = LightningChannel::open(
        cfg,
        coin_op,
        &coin_utxo,
        &alice,
        1_000,
        st.tip().height + 1,
        400_000,
        &alice,
        &bob,
    )
    .unwrap();
    apply_sim(&mut st, miner.owner(), vec![funding_tx]);
    ch.pay(ChannelSide::Alice, 100_000, &alice, &bob).unwrap();

    // Alice broadcasts her latest commitment TX on L1
    let commit = ch.latest_alice_commit.clone();
    apply_sim(&mut st, miner.owner(), vec![commit.tx.clone()]);
    let commit_h = st.tip().height;

    // Alice's delayed `to_local` claim is BLOCKED at commit_h + 4
    let claim_tx = ch
        .claim_delayed_local(&commit, commit_h, &alice, alice.owner(), 1_000)
        .unwrap();
    assert!(matches!(
        validate_normal_tx_against_view(&st, &claim_tx, commit_h + 4),
        Err(ConsensusError::RelativeTimelockNotReached {
            required: 5,
            age: 4
        })
    ));

    // At commit_h + 5 it succeeds!
    mine_empty_blocks(&mut st, miner.owner(), 4);
    let claim_tid = tx_id(&claim_tx.body.encode().unwrap());
    apply_sim(&mut st, miner.owner(), vec![claim_tx]);
    assert_eq!(
        st.get_utxo(&OutPoint {
            txid: claim_tid,
            output_index: 0
        })
        .unwrap()
        .amount,
        299_000
    );
}

#[test]
fn lightning_l2_channel_cheater_revoked_state_penalized_immediately() {
    let miner = MlDsa44KeyPair::generate().unwrap();
    let alice = MlDsa44KeyPair::generate().unwrap();
    let bob = MlDsa44KeyPair::generate().unwrap();
    let mut st = new_sim_state();
    mine_empty_blocks(&mut st, miner.owner(), COINBASE_MATURITY + 2);

    let (coin_op, _) = fund_utxo(&mut st, &miner, alice.owner(), INITIAL_SUBSIDY / 2, 1_000);
    let coin_utxo = st.get_utxo(&coin_op).unwrap();
    let cfg = ChannelConfig {
        chain_id: sim_chain_id(),
        alice_owner: alice.owner(),
        bob_owner: bob.owner(),
        capacity: 500_000,
        csv_delay_blocks: 10,
        commitment_fee: 1_000,
    };
    let (mut ch, funding_tx) = LightningChannel::open(
        cfg,
        coin_op,
        &coin_utxo,
        &alice,
        1_000,
        st.tip().height + 1,
        450_000,
        &alice,
        &bob,
    )
    .unwrap();
    apply_sim(&mut st, miner.owner(), vec![funding_tx]);

    // Save Alice's state-0 commitment before paying Bob (cheating snapshot!)
    let old_alice_state0 = ch.latest_alice_commit.clone();
    ch.pay(ChannelSide::Alice, 200_000, &alice, &bob).unwrap();

    // Alice tries to cheat by broadcasting revoked state 0!
    apply_sim(&mut st, miner.owner(), vec![old_alice_state0.tx.clone()]);
    let cheat_h = st.tip().height;

    // Alice cannot touch her own `to_local` output until cheat_h + 10
    let alice_delay_try = ch
        .claim_delayed_local(&old_alice_state0, cheat_h, &alice, alice.owner(), 1_000)
        .unwrap();
    assert!(matches!(
        validate_normal_tx_against_view(&st, &alice_delay_try, cheat_h + 1),
        Err(ConsensusError::RelativeTimelockNotReached {
            required: 10,
            age: 1
        })
    ));

    // Bob detects the revoked state and IMMEDIATELY sweeps 100% of Alice's 450,000 to_local balance!
    let justice_tx = ch
        .build_penalty_justice_tx(
            ChannelSide::Bob,
            &old_alice_state0.tx,
            cheat_h,
            bob.owner(),
            1_000,
        )
        .unwrap();
    assert!(matches!(
        justice_tx.witness.extended[0],
        ExtendedAuthGroup::RevocableRevoke { .. }
    ));
    let j_tid = tx_id(&justice_tx.body.encode().unwrap());
    apply_sim(&mut st, miner.owner(), vec![justice_tx]);
    assert_eq!(
        st.get_utxo(&OutPoint {
            txid: j_tid,
            output_index: 0
        })
        .unwrap()
        .amount,
        449_000
    );
}

#[test]
fn coinbase_v2_multi_output_p2pool_payout_maturity_and_undo() {
    use std::collections::BTreeSet;
    use upow_consensus::{
        build_multi_output_block_template_from_view, split_coinbase_reward_proportional,
    };
    use upow_primitives::TX_VERSION_V2;

    let mut st = new_sim_state();
    let miners: Vec<MlDsa44KeyPair> = (0..5)
        .map(|_| MlDsa44KeyPair::generate().unwrap())
        .collect();

    // Include a duplicate owner (miners[0]) and a zero-weight entry (miners[2] + dummy)
    let shares = vec![
        (miners[0].owner(), 30),
        (miners[1].owner(), 25),
        (miners[0].owner(), 10), // coalesced into 40 for miners[0]
        (miners[2].owner(), 15),
        (miners[3].owner(), 12),
        (miners[4].owner(), 8),
        (Hash384([0x99; 48]), 0), // zero weight ignored
    ];
    let payouts = split_coinbase_reward_proportional(INITIAL_SUBSIDY, &shares);
    assert_eq!(payouts.len(), 5);
    let unique_owners: BTreeSet<Hash384> = payouts.iter().map(|o| o.owner).collect();
    assert_eq!(unique_owners.len(), 5);
    let total_payout: u128 = payouts.iter().map(|o| u128::from(o.amount)).sum();
    assert_eq!(total_payout, u128::from(INITIAL_SUBSIDY));
    assert!(payouts.iter().all(|o| o.amount > 0));
    // Highest weight (miners[0] = 40/100) comes first
    assert_eq!(payouts[0].owner, miners[0].owner());
    assert_eq!(payouts[0].amount, INITIAL_SUBSIDY * 40 / 100);

    // Check undo restores exact fingerprint and removes all 5 coinbase UTXOs
    let fp_before = st.fingerprint();
    let ts1 = st.tip().timestamp + 120;
    let blk_undo = build_multi_output_block_template_from_view(
        &st,
        &[],
        vec![],
        payouts.clone(),
        1,
        ts1,
    );
    match &blk_undo.transactions[0].body {
        upow_primitives::TxBody::Coinbase(cb) => assert_eq!(cb.version, TX_VERSION_V2),
        _ => panic!("expected coinbase"),
    }
    let cb_tid_undo = tx_id(&blk_undo.transactions[0].body.encode().unwrap());
    let undo = st.apply_block_for_sim_harness_only(&blk_undo).expect("apply multi-output cb");
    for oi in 0..5u32 {
        assert!(st
            .get_utxo(&OutPoint {
                txid: cb_tid_undo,
                output_index: oi
            })
            .is_some());
    }
    st.undo_block(&undo).expect("undo multi-output cb");
    assert_eq!(st.fingerprint(), fp_before);
    for oi in 0..5u32 {
        assert!(st
            .get_utxo(&OutPoint {
                txid: cb_tid_undo,
                output_index: oi
            })
            .is_none());
    }

    // Re-apply multi-output block at height 1 and verify maturity rule on output index 3
    let blk = build_multi_output_block_template_from_view(&st, &[], vec![], payouts.clone(), 2, ts1);
    let cb_tid = tx_id(&blk.transactions[0].body.encode().unwrap());
    st.apply_block_for_sim_harness_only(&blk).expect("apply height 1");
    for (oi, expected) in payouts.iter().enumerate() {
        let rec = st
            .get_utxo(&OutPoint {
                txid: cb_tid,
                output_index: oi as u32,
            })
            .expect("coinbase UTXO present");
        assert!(rec.is_coinbase);
        assert_eq!(rec.amount, expected.amount);
        assert_eq!(rec.owner, expected.owner);
        assert_eq!(rec.created_height, 1);
    }

    // Find which miner owns output_index 3
    let op3 = OutPoint {
        txid: cb_tid,
        output_index: 3,
    };
    let rec3 = st.get_utxo(&op3).unwrap().clone();
    let owner3_kp = miners.iter().find(|kp| kp.owner() == rec3.owner).unwrap();
    let spend_tx = build_signed_tx(
        sim_chain_id(),
        vec![(op3, owner3_kp, &rec3)],
        vec![TxOutput {
            amount: rec3.amount - 1_000,
            owner: miners[0].owner(),
        }],
        1_000,
        0,
    );

    // At height + 99 (spend height 100), coinbase maturity must reject
    assert!(matches!(
        validate_normal_tx_against_view(&st, &spend_tx, 1 + COINBASE_MATURITY - 1),
        Err(ConsensusError::ImmatureCoinbase {
            created: 1,
            height: 100
        })
    ));

    // At height + 100 (spend height 101), spend succeeds!
    assert!(validate_normal_tx_against_view(&st, &spend_tx, 1 + COINBASE_MATURITY).is_ok());
    mine_empty_blocks(&mut st, miners[0].owner(), COINBASE_MATURITY - 1);
    assert_eq!(st.tip().height, COINBASE_MATURITY);
    apply_sim(&mut st, miners[0].owner(), vec![spend_tx]);
    assert!(st.get_utxo(&op3).is_none());
}

#[test]
fn coinbase_v2_rejects_zero_output_mismatch_and_v1_multi() {
    use upow_consensus::build_multi_output_block_template_from_view;
    use upow_primitives::{PROTOCOL_VERSION, TX_VERSION_V2};

    let mut st = new_sim_state();
    let m0 = MlDsa44KeyPair::generate().unwrap();
    let m1 = MlDsa44KeyPair::generate().unwrap();
    let ts = st.tip().timestamp + 120;
    let fp0 = st.fingerprint();

    // Zero-value output inside multi-output v2 coinbase rejected
    let zero_outs = vec![
        TxOutput {
            amount: INITIAL_SUBSIDY,
            owner: m0.owner(),
        },
        TxOutput {
            amount: 0,
            owner: m1.owner(),
        },
    ];
    let blk_zero = build_multi_output_block_template_from_view(&st, &[], vec![], zero_outs, 1, ts);
    assert!(matches!(
        st.apply_block_for_sim_harness_only(&blk_zero),
        Err(ConsensusError::ZeroValueOutput)
    ));
    assert_eq!(st.fingerprint(), fp0);

    // Sum off by -1 rejected
    let under_outs = vec![
        TxOutput {
            amount: INITIAL_SUBSIDY / 2,
            owner: m0.owner(),
        },
        TxOutput {
            amount: INITIAL_SUBSIDY - (INITIAL_SUBSIDY / 2) - 1,
            owner: m1.owner(),
        },
    ];
    let blk_under = build_multi_output_block_template_from_view(&st, &[], vec![], under_outs, 2, ts);
    assert!(matches!(
        st.apply_block_for_sim_harness_only(&blk_under),
        Err(ConsensusError::CoinbaseOutputMismatch)
    ));
    assert_eq!(st.fingerprint(), fp0);

    // Sum off by +1 rejected
    let over_outs = vec![
        TxOutput {
            amount: INITIAL_SUBSIDY / 2,
            owner: m0.owner(),
        },
        TxOutput {
            amount: INITIAL_SUBSIDY - (INITIAL_SUBSIDY / 2) + 1,
            owner: m1.owner(),
        },
    ];
    let blk_over = build_multi_output_block_template_from_view(&st, &[], vec![], over_outs, 3, ts);
    assert!(matches!(
        st.apply_block_for_sim_harness_only(&blk_over),
        Err(ConsensusError::CoinbaseOutputMismatch)
    ));
    assert_eq!(st.fingerprint(), fp0);

    // v1 coinbase with 2 outputs rejected structurally
    let mut blk_v1_multi = build_multi_output_block_template_from_view(
        &st,
        &[],
        vec![],
        vec![
            TxOutput {
                amount: INITIAL_SUBSIDY / 2,
                owner: m0.owner(),
            },
            TxOutput {
                amount: INITIAL_SUBSIDY - (INITIAL_SUBSIDY / 2),
                owner: m1.owner(),
            },
        ],
        4,
        ts,
    );
    if let upow_primitives::TxBody::Coinbase(ref mut cb) = blk_v1_multi.transactions[0].body {
        assert_eq!(cb.version, TX_VERSION_V2);
        cb.version = PROTOCOL_VERSION;
    }
    assert!(matches!(
        st.apply_block_for_sim_harness_only(&blk_v1_multi),
        Err(ConsensusError::Codec(ref msg)) if msg.contains("coinbase output_count")
    ));
    assert_eq!(st.fingerprint(), fp0);
}
