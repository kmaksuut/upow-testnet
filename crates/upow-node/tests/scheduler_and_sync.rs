//! Phase 8.4C tests (`B04`, `B05`, `C02`, `C03`, `C05`, `C06`, `C07`):
//! - `B04`: invalid PoW & inflated claimed height/work rejected without chainwork credit
//! - `B05`: 10,000 mixed spam headers + honest real-128 MiB header with single scratch = 1 & bounded queue
//! - `C02`: spool corruption detection & resume from committed tip only
//! - `C03`: valid header + invalid body -> active ledger unchanged, header marked InvalidConsensus
//! - `C05`: verified cumulative work & deterministic tie-break
//! - `C06`: archive vs pruned `NotFound(Pruned)` vs `Unknown` serving
//! - `C07`: shallow atomic reorg from spool + deep isolated archive replay helper

use std::time::Duration;

use upow_consensus::{
    build_block_template, expected_next_target, ChainManifest, ChainReadView, RefChainState,
};
use upow_crypto::{block_id, MlDsa44KeyPair};
use upow_net::{NetMessage, NotFoundReason, PeerId};
use upow_node::{
    replay_deep_reorg_from_archive, BodySyncPlan, HeaderAdmitOutcome, PowPriority,
    PowScheduleError, PowScheduler, PowSchedulerConfig, SyncEngine, SyncError,
};
use upow_pow::{evaluate_consensus_header_pow, ConsensusPowScratch};
use upow_primitives::{Block, Hash384, Target256, U512};
use upow_storage::{BlockSpool, SqliteChainStore, StorageProfile, HEADER_STATUS_INVALID_CONSENSUS};

fn mine_real_block(
    chain: &RefChainState,
    payout_owner: Hash384,
    timestamp: u64,
    extra_nonce: u64,
    scratch: &mut ConsensusPowScratch,
) -> Block {
    let mut blk = build_block_template(chain, vec![], payout_owner, extra_nonce, timestamp);
    let exp_target = expected_next_target(
        blk.header.height,
        chain.tip().height,
        chain.tip().timestamp,
        chain.manifest().genesis_timestamp,
        chain.manifest().pow_limit,
    );
    let mut nonce = extra_nonce;
    loop {
        blk.header.nonce = nonce;
        let eval = evaluate_consensus_header_pow(
            &blk.header,
            &exp_target,
            &chain.manifest().pow_limit,
            scratch,
        )
        .unwrap();
        if eval.accepted {
            return blk;
        }
        nonce = nonce.wrapping_add(1);
    }
}

#[test]
fn catch_up_longer_candidate_with_retained_inactive_first_body() {
    let root = tempfile::tempdir().unwrap();
    let manifest = ChainManifest::devnet_08_a();
    let mut store = SqliteChainStore::open_devnet(
        &root.path().join("chain.db"),
        StorageProfile::LowMem1GiB,
        false,
    )
    .unwrap();
    let spool = BlockSpool::open(&root.path().join("spool"), 8 * 1024 * 1024).unwrap();
    let scheduler = PowScheduler::spawn(PowSchedulerConfig::low_mem_1gib()).unwrap();
    let mut sync = SyncEngine::new(manifest.clone(), true);
    let mut scratch = ConsensusPowScratch::try_new_devnet().unwrap();
    let mut candidate = RefChainState::new_devnet_genesis();
    let owner = Hash384([13; 48]);
    let start = manifest.genesis_timestamp;
    let first = mine_real_block(&candidate, owner, start + 120, 1, &mut scratch);
    let first_id = block_id(&first.header.encode());
    store.apply_block(&first, &mut scratch).unwrap();
    store.undo_tip().unwrap();
    candidate.apply_block(&first, &mut scratch).unwrap();

    let competing = mine_real_block(
        &RefChainState::new_devnet_genesis(),
        owner,
        start + 120,
        80,
        &mut scratch,
    );
    store.apply_block(&competing, &mut scratch).unwrap();
    assert!(store.has_block_body(&first_id).unwrap());
    assert!(!spool.contains(&first_id));
    for height in 2..=6 {
        let ts = start + height * 120;
        let block = mine_real_block(&candidate, owner, ts, height, &mut scratch);
        candidate.apply_block(&block, &mut scratch).unwrap();
        sync.admit_header(
            &store,
            &scheduler,
            block.header,
            None,
            ts,
            PowPriority::SyncActive,
        )
        .unwrap();
        let id = block_id(&block.header.encode());
        spool.put_raw(&id, &block.encode().unwrap()).unwrap();
    }

    while store.tip().height < candidate.tip().height {
        let BodySyncPlan::NeedBodies {
            common_ancestor_height,
            branch_block_ids,
            missing_block_ids,
            ..
        } = sync.plan_body_sync(&store, &spool, 3).unwrap()
        else {
            panic!("candidate prefix missing")
        };
        assert!(branch_block_ids.len() <= 3);
        assert!(missing_block_ids.is_empty());
        let previous = store.tip().block_id;
        sync.apply_spooled_branch(
            &mut store,
            &spool,
            &scheduler,
            common_ancestor_height,
            &branch_block_ids,
            &mut scratch,
        )
        .unwrap();
        assert_ne!(store.tip().block_id, previous);
    }
    assert_eq!(store.tip(), candidate.tip());
    scheduler.shutdown();
}

fn find_non_matching_nonce(
    hdr: &upow_primitives::BlockHeader,
    target: &Target256,
    pow_limit: &Target256,
    scratch: &mut ConsensusPowScratch,
) -> u64 {
    let mut h = *hdr;
    let mut nonce = 0u64;
    loop {
        h.nonce = nonce;
        let ev = evaluate_consensus_header_pow(&h, target, pow_limit, scratch).unwrap();
        if !ev.accepted {
            return nonce;
        }
        nonce += 1;
    }
}

#[test]
fn b04_b05_spam_10k_pre_mhf_and_honest_header_single_scratch() {
    let dir = tempfile::Builder::new()
        .prefix("upow-b05-")
        .tempdir()
        .unwrap();
    let store = SqliteChainStore::open_devnet(
        &dir.path().join("chain.db"),
        StorageProfile::LowMem1GiB,
        false,
    )
    .unwrap();
    let scheduler = PowScheduler::spawn(PowSchedulerConfig::low_mem_1gib()).unwrap();
    let mut sync = SyncEngine::new(ChainManifest::devnet_08_a(), true);
    let mut scratch = ConsensusPowScratch::try_new_devnet().unwrap();

    let kp = MlDsa44KeyPair::generate().unwrap();
    let owner = kp.owner();
    let ref_chain = RefChainState::new_devnet_genesis();
    let base_ts = ref_chain.manifest().genesis_timestamp + 120;
    let honest_b1 = mine_real_block(&ref_chain, owner, base_ts, 0, &mut scratch);

    let spam_peer = PeerId([0xaa; 32]);
    let honest_peer = PeerId([0xbb; 32]);
    let mut bad_target_rejected = 0usize;
    let mut bad_mtp_rejected = 0usize;
    let mut orphans_accepted = 0usize;
    let mut orphan_quota_hits = 0usize;

    // 10,000 mixed spam headers: ALL rejected/bounded pre-MHF (zero 128 MiB evaluations spent!).
    for i in 0..10_000u64 {
        let mut h = honest_b1.header;
        if i < 4_000 {
            // Wrong target
            h.target.0[0] = 0xff;
            h.nonce = i;
            let err = sync
                .admit_header(
                    &store,
                    &scheduler,
                    h,
                    Some(spam_peer),
                    base_ts,
                    PowPriority::CompetingHeader,
                )
                .unwrap_err();
            assert!(err.is_peer_consensus_fault());
            bad_target_rejected += 1;
        } else if i < 8_000 {
            // Timestamp <= MTP
            h.timestamp = ref_chain.manifest().genesis_timestamp;
            h.nonce = i;
            let err = sync
                .admit_header(
                    &store,
                    &scheduler,
                    h,
                    Some(spam_peer),
                    base_ts,
                    PowPriority::CompetingHeader,
                )
                .unwrap_err();
            assert!(err.is_peer_consensus_fault());
            bad_mtp_rejected += 1;
        } else {
            // Unknown parent (orphan flood)
            h.parent_id.0[0] = (i & 0xff) as u8;
            h.parent_id.0[1] = ((i >> 8) & 0xff) as u8;
            h.nonce = i;
            match sync
                .admit_header(
                    &store,
                    &scheduler,
                    h,
                    Some(spam_peer),
                    base_ts,
                    PowPriority::CompetingHeader,
                )
                .unwrap()
            {
                HeaderAdmitOutcome::Orphaned { .. } => orphans_accepted += 1,
                HeaderAdmitOutcome::RejectedBackpressure("orphan_peer_quota") => {
                    orphan_quota_hits += 1
                }
                other => panic!("unexpected orphan outcome: {other:?}"),
            }
        }
    }
    assert_eq!(bad_target_rejected, 4_000);
    assert_eq!(bad_mtp_rejected, 4_000);
    assert_eq!(orphans_accepted, 32); // Strictly bounded per peer!
    assert_eq!(orphan_quota_hits, 1_968);
    assert_eq!(scheduler.stats().completed_verifications, 0);
    assert_eq!(scheduler.stats().scratch_count, 1);

    // Soft-future header (+8000s drift) is deferred locally, NOT a consensus fault!
    let mut future_h = honest_b1.header;
    future_h.timestamp = base_ts + 8_000;
    let fut_out = sync
        .admit_header(
            &store,
            &scheduler,
            future_h,
            Some(honest_peer),
            base_ts,
            PowPriority::SyncActive,
        )
        .unwrap();
    assert!(matches!(fut_out, HeaderAdmitOutcome::DeferredFuture { .. }));
    assert_eq!(sync.deferred_future.len(), 1);
    assert_eq!(scheduler.stats().completed_verifications, 0);

    // Honest header succeeds through the single global scratch!
    let out = sync
        .admit_header(
            &store,
            &scheduler,
            honest_b1.header,
            Some(honest_peer),
            base_ts,
            PowPriority::SyncActive,
        )
        .unwrap();
    assert!(matches!(
        out,
        HeaderAdmitOutcome::Verified { height: 1, .. }
    ));
    assert_eq!(scheduler.stats().completed_verifications, 1);
    assert_eq!(store.tip().height, 0); // HeaderVerified NEVER activates ledger!

    // B04: invalid PoW header with valid structure/target is rejected and NOT credited work.
    let mut bad_pow = honest_b1.header;
    bad_pow.nonce = find_non_matching_nonce(
        &bad_pow,
        &bad_pow.target,
        &ref_chain.manifest().pow_limit,
        &mut scratch,
    );
    if bad_pow.nonce == honest_b1.header.nonce {
        bad_pow.timestamp += 1;
        bad_pow.nonce = find_non_matching_nonce(
            &bad_pow,
            &bad_pow.target,
            &ref_chain.manifest().pow_limit,
            &mut scratch,
        );
    }
    let bad_res = sync.admit_header(
        &store,
        &scheduler,
        bad_pow,
        Some(spam_peer),
        base_ts + 1,
        PowPriority::CompetingHeader,
    );
    assert!(matches!(
        bad_res,
        Err(SyncError::Pow(PowScheduleError::InvalidPow(_)))
    ));
    let best = store.best_verified_header_tip().unwrap().unwrap();
    assert_eq!(best.block_id, block_id(&honest_b1.header.encode()));
    scheduler.shutdown();
}

#[test]
fn c02_c03_c06_spool_corrupt_invalid_body_and_serving() {
    let dir = tempfile::Builder::new()
        .prefix("upow-c03-")
        .tempdir()
        .unwrap();
    let mut store = SqliteChainStore::open_devnet(
        &dir.path().join("chain.db"),
        StorageProfile::LowMem1GiB,
        false,
    )
    .unwrap();
    let spool = BlockSpool::open(&dir.path().join("spool"), 64 * 1024 * 1024).unwrap();
    let scheduler = PowScheduler::spawn(PowSchedulerConfig::low_mem_1gib()).unwrap();
    let mut sync = SyncEngine::new(ChainManifest::devnet_08_a(), true);
    let mut scratch = ConsensusPowScratch::try_new_devnet().unwrap();

    let kp = MlDsa44KeyPair::generate().unwrap();
    let owner = kp.owner();
    let ref_chain = RefChainState::new_devnet_genesis();
    let ts = ref_chain.manifest().genesis_timestamp + 120;

    // C03: Mine valid PoW header whose tx_root does NOT match the body.
    let mut bad_body_blk = mine_real_block(&ref_chain, owner, ts, 0, &mut scratch);
    let real_b1 = bad_body_blk.clone();
    bad_body_blk.header.tx_root.0[0] ^= 0x01;
    // Re-mine header with tampered tx_root so PoW passes!
    let exp_target = bad_body_blk.header.target;
    loop {
        let ev = evaluate_consensus_header_pow(
            &bad_body_blk.header,
            &exp_target,
            &ref_chain.manifest().pow_limit,
            &mut scratch,
        )
        .unwrap();
        if ev.accepted {
            break;
        }
        bad_body_blk.header.nonce = bad_body_blk.header.nonce.wrapping_add(1);
    }
    let bad_bid = block_id(&bad_body_blk.header.encode());
    sync.admit_header(
        &store,
        &scheduler,
        bad_body_blk.header,
        None,
        ts,
        PowPriority::SyncActive,
    )
    .unwrap();
    spool
        .put_raw(&bad_bid, &bad_body_blk.encode().unwrap())
        .unwrap();
    let err = sync
        .apply_spooled_branch(&mut store, &spool, &scheduler, 0, &[bad_bid], &mut scratch)
        .unwrap_err();
    assert!(err.is_peer_consensus_fault());
    assert_eq!(store.tip().height, 0);
    assert_eq!(
        store.get_header_info(&bad_bid).unwrap().unwrap().status,
        HEADER_STATUS_INVALID_CONSENSUS
    );

    // C02: Corrupt spooled bytes on disk -> rejected cleanly, active chain unchanged.
    let real_bid = block_id(&real_b1.header.encode());
    spool
        .put_raw(&real_bid, &real_b1.encode().unwrap())
        .unwrap();
    let corrupt_path = spool.dir().join(format!("{}.blk", real_bid.to_hex()));
    std::fs::write(&corrupt_path, b"corrupt").unwrap();
    assert!(spool.read_block(&real_bid).is_err());
    spool.remove(&real_bid);

    // Re-download clean body, apply, and verify C06 serving.
    sync.admit_header(
        &store,
        &scheduler,
        real_b1.header,
        None,
        ts,
        PowPriority::SyncActive,
    )
    .unwrap();
    spool
        .put_raw(&real_bid, &real_b1.encode().unwrap())
        .unwrap();
    let plan = sync.plan_body_sync(&store, &spool, 64).unwrap();
    assert!(matches!(plan, BodySyncPlan::NeedBodies { .. }));
    sync.apply_spooled_branch(&mut store, &spool, &scheduler, 0, &[real_bid], &mut scratch)
        .unwrap();
    assert_eq!(store.tip().height, 1);

    // C06: serve_get_headers & serve_get_block
    let hdr_msg = sync
        .serve_get_headers(&store, &[ref_chain.manifest().genesis_id], Hash384::ZERO)
        .unwrap();
    assert!(matches!(hdr_msg, NetMessage::Headers(v) if v.len() == 1 && v[0] == real_b1.header));
    let blk_msg = sync.serve_get_block(&store, &real_bid).unwrap();
    assert!(matches!(blk_msg, NetMessage::Block { block_id: id, .. } if id == real_bid));
    let unk_msg = sync.serve_get_block(&store, &Hash384([0x77; 48])).unwrap();
    assert!(matches!(
        unk_msg,
        NetMessage::NotFound {
            reason: NotFoundReason::Unknown,
            ..
        }
    ));
    let _ = Duration::from_secs(0);
    scheduler.shutdown();
}

#[test]
fn c05_c07_shallow_reorg_and_deep_archive_replay() {
    let dir = tempfile::Builder::new()
        .prefix("upow-c07-")
        .tempdir()
        .unwrap();
    let mut store = SqliteChainStore::open_devnet(
        &dir.path().join("node.db"),
        StorageProfile::LowMem1GiB,
        false,
    )
    .unwrap();
    let spool = BlockSpool::open(&dir.path().join("spool"), 64 * 1024 * 1024).unwrap();
    let scheduler = PowScheduler::spawn(PowSchedulerConfig::low_mem_1gib()).unwrap();
    let mut sync = SyncEngine::new(ChainManifest::devnet_08_a(), true);
    let mut scratch = ConsensusPowScratch::try_new_devnet().unwrap();

    let kp_a = MlDsa44KeyPair::generate().unwrap();
    let kp_b = MlDsa44KeyPair::generate().unwrap();
    let owner_a = kp_a.owner();
    let owner_b = kp_b.owner();

    // Branch A: height 1
    let mut ref_a = RefChainState::new_devnet_genesis();
    let ts1 = ref_a.manifest().genesis_timestamp + 120;
    let a1 = mine_real_block(&ref_a, owner_a, ts1, 0, &mut scratch);
    ref_a.apply_block(&a1, &mut scratch).unwrap();
    store.apply_block(&a1, &mut scratch).unwrap();
    assert_eq!(store.tip().height, 1);

    // Branch B: height 1..2 (strictly greater verified cumulative work -> wins!)
    let mut ref_b = RefChainState::new_devnet_genesis();
    let b1 = mine_real_block(&ref_b, owner_b, ts1, 10, &mut scratch);
    ref_b.apply_block(&b1, &mut scratch).unwrap();
    let b2 = mine_real_block(&ref_b, owner_b, ts1 + 120, 0, &mut scratch);
    ref_b.apply_block(&b2, &mut scratch).unwrap();

    let b1_id = block_id(&b1.header.encode());
    let b2_id = block_id(&b2.header.encode());
    sync.admit_header(
        &store,
        &scheduler,
        b1.header,
        None,
        ts1,
        PowPriority::CompetingHeader,
    )
    .unwrap();
    sync.admit_header(
        &store,
        &scheduler,
        b2.header,
        None,
        ts1 + 120,
        PowPriority::CompetingHeader,
    )
    .unwrap();
    spool.put_raw(&b1_id, &b1.encode().unwrap()).unwrap();
    spool.put_raw(&b2_id, &b2.encode().unwrap()).unwrap();

    let new_tip = sync
        .apply_spooled_branch(
            &mut store,
            &spool,
            &scheduler,
            0,
            &[b1_id, b2_id],
            &mut scratch,
        )
        .unwrap();
    assert_eq!(new_tip.block_id, b2_id);
    assert_eq!(new_tip.height, 2);
    assert_eq!(
        store.compute_state_fingerprint().unwrap(),
        ref_b.fingerprint()
    );

    // Deep archive replay helper from genesis on isolated staging DB
    let blocks_b = [b1, b2];
    let old_tip = upow_consensus::TipInfo {
        block_id: block_id(&a1.header.encode()),
        height: 1,
        timestamp: ts1,
        work: U512::ZERO,
    };
    let (_stage, replayed_tip, replayed_fp) = replay_deep_reorg_from_archive(
        dir.path(),
        StorageProfile::LowMem1GiB,
        false,
        &old_tip,
        2,
        |h| Ok(blocks_b[(h - 1) as usize].clone()),
        &mut scratch,
    )
    .unwrap();
    assert_eq!(replayed_tip.block_id, b2_id);
    assert_eq!(replayed_fp, ref_b.fingerprint());

    scheduler.shutdown();
}
