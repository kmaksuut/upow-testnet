//! `T20`: Mines **120 real `128 MiB` Argon2d blocks** on `UPOW-DEVNET-0.8-A`, saves
//! canonical wire bytes to disk, closes & reopens a fresh SQLite DB, replays all 120 blocks
//! from disk with FULL 128 MiB PoW + Pure ML-DSA-44 verification + periodic reopen checks!

use std::path::PathBuf;
use std::time::Instant;

use upow_consensus::ledger::{build_block_template_from_view, build_signed_tx};
use upow_consensus::ChainReadView;
use upow_crypto::{tx_id, MlDsa44KeyPair};
use upow_pow::{evaluate_consensus_header_pow, ConsensusPowScratch};
use upow_primitives::{Block, OutPoint, TxOutput, COINBASE_MATURITY, INITIAL_SUBSIDY};
use upow_storage::{SqliteChainStore, StorageProfile};

#[test]
fn t20_live_120_real_128mib_blocks_durable_disk_replay() {
    let t0 = Instant::now();
    let dir: PathBuf =
        std::env::temp_dir().join(format!("upow_t20_live_120_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let blk_dir = dir.join("blocks");
    std::fs::create_dir_all(&blk_dir).unwrap();
    let db_path = dir.join("chain.db");

    let mut scratch = ConsensusPowScratch::try_new_devnet().unwrap();
    let mut store =
        SqliteChainStore::open_devnet(&db_path, StorageProfile::LowMem1GiB, true).unwrap();
    let miner = MlDsa44KeyPair::generate().unwrap();
    let recipient = MlDsa44KeyPair::generate().unwrap();

    let mut cb1_op = None;
    let mut cb1_rec = None;
    let mut total_nonces = 0u64;
    let mut fp_119 = None;
    let burn_amt = 25_000u64;

    for h in 1..=120u64 {
        let mut txs = Vec::new();
        if h == COINBASE_MATURITY + 1 {
            let fee = 50_000u64;
            txs.push(build_signed_tx(
                store.manifest().chain_id,
                vec![(cb1_op.unwrap(), &miner, cb1_rec.as_ref().unwrap())],
                vec![TxOutput {
                    amount: INITIAL_SUBSIDY - fee - burn_amt,
                    owner: recipient.owner(),
                }],
                fee,
                burn_amt,
            ));
        }
        let ts = store.tip().timestamp + 120;
        let mut blk = build_block_template_from_view(
            &store,
            &store.load_recent_timestamps().unwrap(),
            txs,
            miner.owner(),
            0,
            ts,
        );
        let exp_target = store.expected_next_target();
        let mut found = false;
        for nonce in 0..50_000u64 {
            blk.header.nonce = nonce;
            total_nonces += 1;
            let eval = evaluate_consensus_header_pow(
                &blk.header,
                &exp_target,
                &store.manifest().pow_limit,
                &mut scratch,
            )
            .unwrap();
            if eval.accepted {
                found = true;
                break;
            }
        }
        assert!(found, "nonce search failed at height {h}");

        // Persist canonical wire block bytes before apply
        let raw = blk.encode().unwrap();
        std::fs::write(blk_dir.join(format!("{h:06}.blk")), &raw).unwrap();

        store.apply_block(&blk, &mut scratch).unwrap();
        if h == 1 {
            let op = OutPoint {
                txid: tx_id(&blk.transactions[0].body.encode().unwrap()),
                output_index: 0,
            };
            cb1_op = Some(op);
            cb1_rec = store.get_utxo_point(&op).unwrap();
        }
        if h == 119 {
            fp_119 = Some(store.compute_state_fingerprint().unwrap());
        }
    }

    let fp_120 = store.compute_state_fingerprint().unwrap();
    let stats = store.storage_stats().unwrap();
    assert_eq!(stats.active_height, 120);
    assert_eq!(stats.total_minted, 120 * INITIAL_SUBSIDY);
    assert_eq!(stats.total_burned, burn_amt);
    store.integrity_check().unwrap();

    // Undo block 120 -> exact height 119 fingerprint!
    store.undo_tip().unwrap();
    assert_eq!(store.compute_state_fingerprint().unwrap(), fp_119.unwrap());
    drop(store);

    // FULL REPLAY from canonical disk wire bytes into a BRAND-NEW SQLite DB with periodic reopens!
    let replay_db = dir.join("replay.db");
    let mut replay =
        SqliteChainStore::open_devnet(&replay_db, StorageProfile::LowMem1GiB, true).unwrap();
    for h in 1..=120u64 {
        let raw = std::fs::read(blk_dir.join(format!("{h:06}.blk"))).unwrap();
        let blk = Block::decode(&raw).unwrap();
        replay.apply_block(&blk, &mut scratch).unwrap();
        if h % 40 == 0 {
            drop(replay);
            replay = SqliteChainStore::open_devnet(&replay_db, StorageProfile::LowMem1GiB, true)
                .unwrap();
        }
    }
    assert_eq!(replay.compute_state_fingerprint().unwrap(), fp_120);
    replay.integrity_check().unwrap();
    println!(
        "T20_DURABLE_REPLAY_OK blocks=120 total_nonces={} elapsed_s={:.2} db_bytes={}",
        total_nonces,
        t0.elapsed().as_secs_f64(),
        stats.db_file_bytes
    );

    drop(replay);
    let _ = std::fs::remove_dir_all(&dir);
}
