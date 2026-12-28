#![cfg(feature = "public-testnet")]
use std::time::{Duration, Instant};
use upow_consensus::{
    build_block_template_from_view, build_signed_tx, validate_normal_tx_against_view,
    ChainManifest, ChainReadView, ConsensusError,
};
use upow_crypto::{tx_id, MlDsa44KeyPair};
use upow_mempool::{Mempool, MempoolConfig, MempoolError};
use upow_pow::{evaluate_consensus_header_pow, ConsensusPowScratch};
use upow_primitives::*;
use upow_storage::{SqliteChainStore, StorageProfile};
use upow_wallet::{
    encode_owner_address, prepare_transfer_plan, sign_transfer_plan, AddressNetwork,
};

fn solve(db: &SqliteChainStore, b: &mut Block, s: &mut ConsensusPowScratch) {
    let t = db.expected_next_target();
    while !evaluate_consensus_header_pow(&b.header, &t, &db.manifest().pow_limit, s)
        .unwrap()
        .accepted
    {
        b.header.nonce += 1;
    }
}

#[test]
fn limits_and_identity() {
    let m = ChainManifest::devnet_08_a();
    assert_eq!(
        m.chain_id,
        upow_crypto::chain_id_from_name("UPOW-TESTNET-1")
    );
    assert_ne!(m.chain_id.0, PILOT_CHAIN_ID_BYTES);
    assert_eq!(AddressNetwork::active().hrp_str(), "utn");
    for (n, fee) in [(1, 1), (4096, 1), (4097, 2), (524288, 128)] {
        assert_eq!(minimum_fee(n), fee);
    }
    for h in [
        0, 1, 525960, 525961, 1051920, 1051921, 1577880, 1577881, 2103840, 2103841, 31500001,
    ] {
        assert_eq!(
            upow_consensus::block_subsidy(h),
            upow_consensus::next::subsidy(h)
        );
        assert_eq!(
            upow_consensus::cumulative_subsidy_through(h).unwrap() as u128,
            upow_consensus::next::issued(h)
        );
    }
    let v = upow_consensus::RefChainState::new_devnet_genesis();
    let mut pool = Mempool::new(MempoolConfig::low_mem_1gib(), m.genesis_id, 0);
    let now = Instant::now();
    for i in 0..256u16 {
        let mut peer = [0; 32];
        peer[..2].copy_from_slice(&i.to_le_bytes());
        assert!(matches!(
            pool.admit_raw_tx(&v, &[], Some(peer), now),
            Err(MempoolError::Codec(_))
        ));
    }
    assert!(matches!(
        pool.admit_raw_tx(&v, &[], Some([9; 32]), now),
        Err(MempoolError::PeerRateLimited)
    ));
    let later = now + Duration::from_secs(11);
    assert!(matches!(
        pool.admit_raw_tx(&v, &[], Some([9; 32]), later),
        Err(MempoolError::Codec(_))
    ));
    let large = vec![0; MAX_TX_FRAME_BYTES];
    for i in 0..15 {
        assert!(matches!(
            pool.admit_raw_tx(&v, &large, Some([i; 32]), later),
            Err(MempoolError::Codec(_))
        ));
    }
    assert!(matches!(
        pool.admit_raw_tx(&v, &large, Some([55; 32]), later),
        Err(MempoolError::PeerRateLimited)
    ));
}

#[test]
fn real_pow_fee_burn_reopen_and_undo() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("chain.db");
    let open = || SqliteChainStore::open_devnet(&path, StorageProfile::LowMem1GiB, true).unwrap();
    let mut db = open();
    let mut scratch = ConsensusPowScratch::try_new_devnet().unwrap();
    let alice = MlDsa44KeyPair::generate().unwrap();
    let bob = MlDsa44KeyPair::generate().unwrap();
    let cid = db.manifest().chain_id;
    let mut coins = vec![];
    for h in 1..=101 {
        let mut b = build_block_template_from_view(
            &db,
            &[],
            vec![],
            alice.owner(),
            h,
            GENESIS_TIMESTAMP + 120 * h,
        );
        solve(&db, &mut b, &mut scratch);
        db.apply_block(&b, &mut scratch).unwrap();
        if h <= 2 {
            let op = OutPoint {
                txid: tx_id(&b.transactions[0].body.encode().unwrap()),
                output_index: 0,
            };
            let rec = db.get_utxo(&op).unwrap().unwrap();
            assert_eq!(rec.amount, 1000 * COIN);
            coins.push((op, rec));
        }
    }
    let prev = db.compute_state_fingerprint().unwrap();
    let recipient = encode_owner_address(AddressNetwork::Testnet, &bob.owner()).unwrap();
    let prepare = |fee| {
        prepare_transfer_plan(
            AddressNetwork::Testnet,
            cid,
            101,
            &coins,
            alice.owner(),
            &recipient,
            COIN,
            fee,
            2,
        )
    };
    assert!(prepare(0).is_err());
    let plan = prepare(1).unwrap();
    let signed = sign_transfer_plan(&alice, &plan).unwrap();
    let raw = hex::decode(signed.raw_tx_hex).unwrap();
    assert_eq!(raw.len(), 3967);
    let mut wrong = plan.clone();
    wrong.chain_id_hex = Hash256(PILOT_CHAIN_ID_BYTES).to_hex();
    assert!(sign_transfer_plan(&alice, &wrong).is_err());
    let make = |i: usize, fee: u64| {
        build_signed_tx(
            cid,
            vec![(coins[i].0, &alice, &coins[i].1)],
            vec![TxOutput {
                owner: bob.owner(),
                amount: 1000 * COIN - fee - 2,
            }],
            fee,
            2,
        )
    };
    let free = make(0, 0);
    assert!(matches!(
        validate_normal_tx_against_view(&db, &free, 102),
        Err(ConsensusError::FeeTooLow(1))
    ));
    let mut pool = Mempool::new(MempoolConfig::low_mem_1gib(), db.tip().block_id, 101);
    let now = Instant::now();
    assert!(matches!(
        pool.admit_raw_tx(&db, &free.encode_framed().unwrap(), Some([1; 32]), now),
        Err(MempoolError::FeeTooLow)
    ));
    let mut invalid = build_block_template_from_view(
        &db,
        &[],
        vec![free],
        bob.owner(),
        102,
        GENESIS_TIMESTAMP + 120 * 102,
    );
    solve(&db, &mut invalid, &mut scratch);
    assert!(db.apply_block(&invalid, &mut scratch).is_err());
    assert_eq!(prev, db.compute_state_fingerprint().unwrap());
    pool.admit_raw_tx(&db, &raw, Some([1; 32]), now).unwrap();
    let priority = make(
        if plan.inputs[0].txid_hex == coins[0].0.txid.to_hex() {
            1
        } else {
            0
        },
        10,
    );
    pool.admit_raw_tx(&db, &priority.encode_framed().unwrap(), Some([2; 32]), now)
        .unwrap();
    // A larger bid can outrank the resident but still cannot fit after eviction.
    let mut cfg = MempoolConfig::low_mem_1gib();
    cfg.max_bytes = pool.tracked_bytes() / 2 + 128;
    let mut small = Mempool::new(cfg, db.tip().block_id, 101);
    small.admit_raw_tx(&db, &raw, None, now).unwrap();
    let other = if plan.inputs[0].txid_hex == coins[0].0.txid.to_hex() {
        1
    } else {
        0
    };
    let large = |fee: u64| {
        build_signed_tx(
            cid,
            vec![(coins[other].0, &alice, &coins[other].1)],
            (0..16)
                .map(|i| TxOutput {
                    owner: bob.owner(),
                    amount: if i == 0 { 1000 * COIN - 15 - fee } else { 1 },
                })
                .collect(),
            fee,
            0,
        )
    };
    let bigger = large(1);
    assert!(matches!(
        validate_normal_tx_against_view(&db, &bigger, 102),
        Err(ConsensusError::FeeTooLow(2))
    ));
    assert!(validate_normal_tx_against_view(&db, &large(2), 102).is_ok());
    assert!(matches!(
        small.admit_raw_tx(&db, &large(100).encode_framed().unwrap(), None, now),
        Err(MempoolError::MempoolFull)
    ));
    assert_eq!(small.len(), 1);
    let mut b =
        pool.build_mining_template(&db, &[], bob.owner(), 102, GENESIS_TIMESTAMP + 120 * 102);
    assert_eq!(b.transactions[1], priority);
    let TxBody::Coinbase(cb) = &b.transactions[0].body else {
        panic!()
    };
    assert_eq!(cb.claimed_fee, 11);
    solve(&db, &mut b, &mut scratch);
    db.apply_block(&b, &mut scratch).unwrap();
    drop(db);
    let mut db = open();
    assert_eq!(db.total_minted(), 102 * 1000 * COIN);
    assert_eq!(db.total_burned(), 4);
    db.undo_tip().unwrap();
    assert_eq!(prev, db.compute_state_fingerprint().unwrap());
}
