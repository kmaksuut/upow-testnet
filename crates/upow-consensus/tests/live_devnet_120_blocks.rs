//! Live `UPOW-DEVNET-0.8-A` integration test (Phase 8.3A hardened API):
//! Mines **120 real blocks** using **real 128 MiB Argon2d** PoW starting from
//! the exact genesis block, crosses the 100-block coinbase maturity boundary,
//! executes a real Pure ML-DSA-44 transfer + fee + explicit burn, and verifies
//! exact minted/burned/circulating counters + validated rollback!
//!
//! ZERO `verify_pow: bool` bypass flags exist in production API.

use std::time::Instant;
use upow_consensus::ledger::{build_block_template, build_signed_tx};
use upow_consensus::RefChainState;
use upow_crypto::{tx_id, MlDsa44KeyPair};
use upow_pow::{evaluate_consensus_header_pow, ConsensusPowScratch};
use upow_primitives::{OutPoint, TxOutput, COINBASE_MATURITY, INITIAL_SUBSIDY};

#[test]
fn live_devnet_120_real_128mib_blocks_with_maturity_transfer_and_burn() {
    let t0 = Instant::now();
    let mut st = RefChainState::new_devnet_genesis();
    let mut scratch = ConsensusPowScratch::try_new_devnet().unwrap();
    let miner = MlDsa44KeyPair::generate().unwrap();
    let recipient = MlDsa44KeyPair::generate().unwrap();

    let mut undos = Vec::with_capacity(120);
    let mut cb1_op = None;
    let mut cb1_rec = None;
    let mut total_nonces_tried = 0u64;
    let mut burn_total = 0u64;
    let mut transfer_done = false;
    let mut fp_at_119 = None;

    for h in 1..=120u64 {
        let mut txs = Vec::new();
        if h == COINBASE_MATURITY + 1 {
            let op = cb1_op.unwrap();
            let rec = cb1_rec.clone().unwrap();
            let fee = 50_000u64;
            let burn = 25_000u64;
            let tx = build_signed_tx(
                st.chain_id(),
                vec![(op, &miner, &rec)],
                vec![TxOutput {
                    amount: INITIAL_SUBSIDY - fee - burn,
                    owner: recipient.owner(),
                }],
                fee,
                burn,
            );
            burn_total += burn;
            transfer_done = true;
            txs.push(tx);
        }

        let ts = st.tip().timestamp + 120;
        let mut blk = build_block_template(&st, txs, miner.owner(), 0, ts);
        let exp_target = st.expected_next_target();

        let mut found = false;
        for nonce in 0..10_000u64 {
            blk.header.nonce = nonce;
            total_nonces_tried += 1;
            let eval = evaluate_consensus_header_pow(
                &blk.header,
                &exp_target,
                &st.pow_limit(),
                &mut scratch,
            )
            .unwrap();
            if eval.accepted {
                found = true;
                break;
            }
        }
        assert!(
            found,
            "failed to find valid 128 MiB PoW nonce at height {h}"
        );

        let undo = st.apply_block(&blk, &mut scratch).unwrap();
        if h == 1 {
            let tid = tx_id(&blk.transactions[0].body.encode().unwrap());
            let op = OutPoint {
                txid: tid,
                output_index: 0,
            };
            cb1_op = Some(op);
            cb1_rec = Some(st.get_utxo(&op).cloned().unwrap());
        }
        if h == 119 {
            fp_at_119 = Some(st.fingerprint());
        }
        undos.push(undo);
    }

    assert!(transfer_done);
    assert_eq!(st.tip().height, 120);
    assert_eq!(st.total_minted(), 120 * INITIAL_SUBSIDY);
    assert_eq!(st.total_burned(), burn_total);
    let utxo_sum: u64 = st.utxos_iter().map(|(_, r)| r.amount).sum();
    assert_eq!(utxo_sum, st.circulating());
    assert_eq!(st.circulating(), 120 * INITIAL_SUBSIDY - burn_total);

    let u120 = undos.pop().unwrap();
    st.undo_block(&u120).unwrap();
    assert_eq!(st.fingerprint(), fp_at_119.unwrap());

    println!(
        "LIVE_DEVNET_120_OK blocks=120 total_nonces={} elapsed_s={:.2} minted={} burned={}",
        total_nonces_tried,
        t0.elapsed().as_secs_f64(),
        120 * INITIAL_SUBSIDY,
        burn_total
    );
}
