//! K08, O17, O18, O19 regression suite for P2Pool durable sharechain & PQ TLS 1.3 Stratum.

use upow_consensus::ChainManifest;
use upow_node::p2pool::{LoadOutcome, P2PoolConfig, P2PoolEngine, ShareAdmitResult};
use upow_pow::PowEvaluation;
use upow_primitives::{BlockHeader, Hash256, Hash384, Target256};

fn synthetic_header(height: u64, nonce: u64) -> BlockHeader {
    let m = ChainManifest::active_network();
    BlockHeader {
        version: 1,
        chain_id: m.chain_id,
        height,
        timestamp: m.genesis_timestamp + height * 120,
        parent_id: m.genesis_id,
        tx_root: Hash384([1; 48]),
        witness_root: Hash384([2; 48]),
        target: Target256::POW_LIMIT,
        nonce,
    }
}

fn synthetic_eval(header: &BlockHeader) -> PowEvaluation {
    PowEvaluation {
        preimage: Vec::new(),
        salt: Hash256::ZERO,
        mhf_output: Hash256::ZERO,
        digest: Hash256([0x00; 32]),
        block_id: upow_crypto::block_id(&header.encode()),
        accepted: false,
        verified_token: None,
    }
}

#[test]
fn k08_p2pool_share_credit_survives_restart_and_corrupt_state_fails_closed() {
    let dir = tempfile::tempdir().unwrap();
    let state_path = dir.path().join("p2pool-state-v1.json");
    let m = ChainManifest::active_network();
    let owner_a = Hash384([0xaa; 48]);
    let owner_b = Hash384([0xbb; 48]);
    let fallback = Hash384([0xff; 48]);

    // Fresh pool has LoadOutcome::Fresh
    assert!(matches!(
        P2PoolEngine::load_state_file(&state_path, m.chain_id, m.genesis_id, "pool-1").unwrap(),
        LoadOutcome::Fresh
    ));

    let cfg = P2PoolConfig {
        pplns_window_shares: 10,
        min_payout_atomic: 1,
        pool_id: "pool-1".into(),
        ..P2PoolConfig::default()
    };
    let mut eng = P2PoolEngine::new(cfg.clone());
    let h1 = synthetic_header(10, 1);
    let h2 = synthetic_header(10, 2);
    let eval = synthetic_eval(&h1);
    assert!(matches!(
        eng.admit_verified_share(
            &h1,
            owner_a,
            Target256::POW_LIMIT,
            Target256([0; 32]),
            Target256::POW_LIMIT,
            1000,
            &eval
        ),
        Ok(ShareAdmitResult::Accepted { .. })
    ));
    assert!(matches!(
        eng.admit_verified_share(
            &h2,
            owner_b,
            Target256::POW_LIMIT,
            Target256([0; 32]),
            Target256::POW_LIMIT,
            1001,
            &synthetic_eval(&h2)
        ),
        Ok(ShareAdmitResult::Accepted { .. })
    ));
    let before_payouts = eng.compute_pplns_payouts(1_000_000_000, fallback);
    assert_eq!(before_payouts.len(), 2);

    // Persist and restore into fresh engine
    let snap = eng.export_state(m.chain_id, m.genesis_id);
    P2PoolEngine::write_state_atomic(&state_path, &snap).unwrap();

    let restored_state =
        match P2PoolEngine::load_state_file(&state_path, m.chain_id, m.genesis_id, "pool-1")
            .unwrap()
        {
            LoadOutcome::Restored(s) => s,
            LoadOutcome::Fresh => panic!("expected restored state"),
        };
    let mut eng2 = P2PoolEngine::new(cfg.clone());
    eng2.restore_from_state(restored_state).unwrap();
    let after_payouts = eng2.compute_pplns_payouts(1_000_000_000, fallback);
    assert_eq!(
        before_payouts, after_payouts,
        "uninterrupted and restarted payouts must match exactly"
    );
    assert_eq!(eng2.stats().window_len, 2);

    // Duplicate share MUST still be rejected after restart
    assert!(eng2
        .admit_verified_share(
            &h1,
            owner_a,
            Target256::POW_LIMIT,
            Target256([0; 32]),
            Target256::POW_LIMIT,
            1002,
            &eval
        )
        .is_err());

    // Wrong chain_id / wrong pool_id / corrupt file MUST fail closed (never Fresh!)
    assert!(P2PoolEngine::load_state_file(
        &state_path,
        Hash256([0x99; 32]),
        m.genesis_id,
        "pool-1"
    )
    .is_err());
    assert!(
        P2PoolEngine::load_state_file(&state_path, m.chain_id, m.genesis_id, "other-pool").is_err()
    );
    std::fs::write(&state_path, b"corrupt-bytes").unwrap();
    assert!(
        P2PoolEngine::load_state_file(&state_path, m.chain_id, m.genesis_id, "pool-1").is_err()
    );
}

#[test]
fn o17_direct_payouts_conserve_reward_without_unfunded_credit() {
    let owner_big = Hash384([0x01; 48]);
    let owner_small = Hash384([0x02; 48]);
    let fallback = Hash384([0xff; 48]);
    let coin = 100_000_000u64;
    let total_reward = 1_000 * coin;

    let cfg = P2PoolConfig {
        pplns_window_shares: 20,
        min_payout_atomic: 200 * coin, // 200 UPOW threshold
        ..P2PoolConfig::default()
    };
    let mut eng = P2PoolEngine::new(cfg);
    // 9 shares for owner_big, 1 share for owner_small -> raw split is 900 UPOW / 100 UPOW
    for n in 1..=9 {
        eng.admit_verified_share(
            &synthetic_header(1, n),
            owner_big,
            Target256::POW_LIMIT,
            Target256([0; 32]),
            Target256::POW_LIMIT,
            100 + n,
            &synthetic_eval(&synthetic_header(1, n)),
        )
        .unwrap();
    }
    eng.admit_verified_share(
        &synthetic_header(1, 10),
        owner_small,
        Target256::POW_LIMIT,
        Target256([0; 32]),
        Target256::POW_LIMIT,
        110,
        &synthetic_eval(&synthetic_header(1, 10)),
    )
    .unwrap();

    let (outputs, carried) = eng.compute_template_payouts(total_reward, fallback);
    assert_eq!(outputs.len(), 2);
    assert_eq!(outputs[0].owner, owner_big);
    assert_eq!(outputs[0].amount, 900 * coin);
    assert_eq!(outputs[1].owner, owner_small);
    assert_eq!(outputs[1].amount, 100 * coin);
    assert!(carried.is_empty());
    for reward in [0, 1, 17, 1000 * coin + 1, u64::MAX] {
        let payouts = eng.compute_pplns_payouts(reward, fallback);
        assert_eq!(payouts.iter().map(|o| o.amount).sum::<u64>(), reward);
        assert!(payouts.iter().all(|o| o.amount > 0));
    }
    // Threshold equality (100 UPOW == 100 UPOW) MUST pay both directly
    let mut eng_eq = P2PoolEngine::new(P2PoolConfig {
        min_payout_atomic: 100 * coin,
        ..P2PoolConfig::default()
    });
    for n in 1..=9 {
        eng_eq
            .admit_verified_share(
                &synthetic_header(1, n),
                owner_big,
                Target256::POW_LIMIT,
                Target256([0; 32]),
                Target256::POW_LIMIT,
                100 + n,
                &synthetic_eval(&synthetic_header(1, n)),
            )
            .unwrap();
    }
    eng_eq
        .admit_verified_share(
            &synthetic_header(1, 10),
            owner_small,
            Target256::POW_LIMIT,
            Target256([0; 32]),
            Target256::POW_LIMIT,
            110,
            &synthetic_eval(&synthetic_header(1, 10)),
        )
        .unwrap();
    let (out_eq, carried_eq) = eng_eq.compute_template_payouts(total_reward, fallback);
    assert_eq!(out_eq.len(), 2);
    assert!(carried_eq.is_empty());
    assert_eq!(out_eq.iter().map(|o| o.amount).sum::<u64>(), total_reward);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn o18_o19_stratum_pq_loopback_and_graceful_shutdown() {
    use std::net::SocketAddr;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::time::Duration;
    use upow_net::{NodeIdentity, PeerAuthPolicy};
    use upow_node::stratum::{
        run_stratum_miner_with_policy, start_stratum_server, StratumServerConfig,
    };
    use upow_node::{NodeConfig, RunningNode};
    use upow_storage::StorageProfile;

    let free = || -> SocketAddr {
        std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
    };

    let tmp_node = tempfile::tempdir().unwrap();
    let tmp_pool = tempfile::tempdir().unwrap();
    let owner = Hash384([0x44; 48]);

    let node_cfg = NodeConfig::for_profile(
        tmp_node.path().to_path_buf(),
        free(),
        StorageProfile::LowMem1GiB,
    );
    let node = RunningNode::start(node_cfg).await.unwrap();

    let id_path = tmp_pool.path().join("pool-identity-v2.json");
    let state_path = tmp_pool.path().join("p2pool-state-v1.json");
    let mut scfg = StratumServerConfig::pilot_default(free(), owner);
    scfg.identity_path = Some(id_path.clone());
    scfg.state_path = Some(state_path.clone());
    let server = start_stratum_server(node.handle.clone(), scfg)
        .await
        .unwrap();
    assert!(server.is_ready());
    let s_addr = server.local_addr();
    let pinned_id = NodeIdentity::load_from_file(&id_path).unwrap().peer_id();

    // Connect miner with pinned pool PeerId over PQ TLS 1.3 + mutual ML-DSA-87.
    let stop = Arc::new(AtomicBool::new(false));
    let stop_c = Arc::clone(&stop);
    let mut policy = PeerAuthPolicy::default();
    policy.expected_peer_id = Some(pinned_id);
    let miner_task = tokio::spawn(async move {
        run_stratum_miner_with_policy(s_addr, owner, "test-worker".into(), 1, 20, stop_c, policy)
            .await
    });

    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!(server.active_workers(), 1);
    let sample = server.public_sample();
    assert_eq!(sample["session_counts"].as_array().unwrap().len(), 1);
    assert!(!sample.to_string().contains("test-worker"));
    assert!(!sample.to_string().contains(&owner.to_hex()));

    // Wrong peer pin must be rejected.
    let stop_bad = Arc::new(AtomicBool::new(false));
    let mut bad_policy = PeerAuthPolicy::default();
    bad_policy.expected_peer_id = Some(upow_net::PeerId([0x99; 32]));
    let bad_res =
        run_stratum_miner_with_policy(s_addr, owner, "bad-pin".into(), 1, 10, stop_bad, bad_policy)
            .await;
    assert!(
        bad_res.is_err(),
        "wrong pool peer pin must fail PQ TLS handshake"
    );

    // O19: graceful shutdown drains connected worker cleanly under bounded deadline.
    stop.store(true, Ordering::SeqCst);
    server.shutdown().await;
    let stats = tokio::time::timeout(Duration::from_secs(5), miner_task)
        .await
        .expect("miner task exited on shutdown")
        .expect("join ok")
        .expect("miner ok");
    assert!(
        stats.jobs_received >= 1,
        "expected at least 1 NewJob over PQ TLS Stratum"
    );

    // PQ02: pool identity persists identically across restart.
    let pinned_after = NodeIdentity::load_from_file(&id_path).unwrap().peer_id();
    assert_eq!(pinned_id, pinned_after);

    node.handle.shutdown().await;
}

#[test]
fn pilot_rejects_unpayable_owner_and_retains_prior_credits() {
    let mut pool = P2PoolEngine::new(P2PoolConfig {
        max_payout_outputs: 2,
        min_payout_atomic: 0,
        ..Default::default()
    });
    let mut take = |n: u8| {
        let h = synthetic_header(1, n.into());
        pool.admit_verified_share(
            &h,
            Hash384([n; 48]),
            Target256::POW_LIMIT,
            Target256([0; 32]),
            Target256::POW_LIMIT,
            100 + u64::from(n),
            &synthetic_eval(&h),
        )
    };
    take(1).unwrap();
    take(2).unwrap();
    assert!(matches!(
        take(3),
        Err(upow_node::P2PoolError::PayoutCapacity)
    ));
    assert_eq!(pool.stats().total_shares_accepted, 2);
    let (paid, held) = pool.compute_template_payouts(1000, Hash384([9; 48]));
    assert!(held.is_empty());
    assert_eq!(paid.len(), 2);
    assert!(paid.iter().all(|p| p.amount == 500));
    assert_eq!(pool.sampled_hashrate(105), Some(4.0));
    assert_eq!(
        pool.current_round_effort_pct(&Target256::POW_LIMIT),
        Some(200.0)
    );
}

#[test]
fn cold_start_difficulty_tracks_observed_share_spacing() {
    let target = Target256::DAA_BASE_TARGET;
    let run = |gap| {
        let mut pool = P2PoolEngine::new(P2PoolConfig::default());
        for n in 1..=4 {
            let h = synthetic_header(1, n);
            pool.admit_verified_share(
                &h,
                Hash384([1; 48]),
                target,
                Target256([0; 32]),
                Target256::POW_LIMIT,
                n * gap,
                &synthetic_eval(&h),
            )
            .unwrap();
        }
        pool.expected_share_target(Target256([0; 32])).0
    };
    assert!(run(5) < target.0);
    assert_eq!(run(10), target.0);
    assert!(run(20) > target.0);
}

#[test]
fn direct_window_partial_boundary_exact_capacity_and_policy_restore() {
    let cfg = P2PoolConfig {
        window_work: 24,
        ..Default::default()
    };
    let mut pool = P2PoolEngine::new(cfg.clone());
    let fallback = Hash384([9; 48]);
    assert_eq!(pool.compute_pplns_payouts(100, fallback)[0].owner, fallback);
    let m = ChainManifest::active_network();
    for i in 1u64..=1000 {
        let mut owner = [0; 48];
        owner[..8].copy_from_slice(&i.to_le_bytes());
        let h = synthetic_header(1, i);
        let result = pool.admit_verified_share(
            &h,
            Hash384(owner),
            Target256::POW_LIMIT,
            Target256::POW_LIMIT,
            Target256::POW_LIMIT,
            100 + i,
            &synthetic_eval(&h),
        );
        if i <= 256 {
            result.unwrap();
        } else {
            assert!(matches!(
                result,
                Err(upow_node::P2PoolError::PayoutCapacity)
            ));
        }
        if i == 2 {
            let p = pool.compute_pplns_payouts(300, fallback);
            assert_eq!(p.iter().map(|o| o.amount).collect::<Vec<_>>(), [100, 200]);
        }
        if i == 255 || i == 256 {
            assert_eq!(pool.stats().unique_miners, i as usize);
        }
    }
    let state = pool.export_state(m.chain_id, m.genesis_id);
    let mut other = P2PoolEngine::new(P2PoolConfig {
        window_work: 25,
        ..cfg
    });
    assert!(other.restore_from_state(state.clone()).is_err());
    assert_eq!(other.stats().window_len, 0);
    let mut restart = P2PoolEngine::new(pool.config().clone());
    restart.restore_from_state(state).unwrap();
    assert_eq!(
        pool.compute_pplns_payouts(100000000001, fallback),
        restart.compute_pplns_payouts(100000000001, fallback)
    );
}

#[test]
fn mini_standard_and_wrong_evaluation() {
    use upow_node::stratum::WorkerProfile;
    assert_eq!(WorkerProfile::Mini.seconds(20), 45);
    assert_eq!(WorkerProfile::Standard.seconds(20), 20);
    assert!(WorkerProfile::parse("automatic").is_err());
    let mut pool = P2PoolEngine::new(P2PoolConfig::default());
    assert!(pool
        .admit_verified_share(
            &synthetic_header(1, 1),
            Hash384([1; 48]),
            Target256::POW_LIMIT,
            Target256::POW_LIMIT,
            Target256::POW_LIMIT,
            100,
            &synthetic_eval(&synthetic_header(1, 2))
        )
        .is_err());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn payout_review_is_explicit_single_use_and_cancellable() {
    use std::sync::{Arc, Mutex, atomic::{AtomicBool, Ordering}};
    use std::time::Duration;
    use upow_net::{NodeIdentity, PeerAuthPolicy};
    use upow_node::stratum::{PoolConsent, PoolReview, StratumClientStats, WorkerProfile,
        run_reviewed_miner, start_stratum_server, StratumServerConfig};
    use upow_node::{NodeConfig, RunningNode};
    use upow_storage::StorageProfile;

    let root = tempfile::tempdir().unwrap();
    let local = "127.0.0.1:0".parse().unwrap();
    let node = RunningNode::start(NodeConfig::for_profile(
        root.path().join("node"), local, StorageProfile::LowMem1GiB,
    )).await.unwrap();
    let fallback = Hash384([0x44; 48]);
    let beneficiary = Hash384([0x33; 48]);
    let id_path = root.path().join("identity.json");
    let mut cfg = StratumServerConfig::pilot_default(local, fallback);
    cfg.identity_path = Some(id_path.clone());
    cfg.state_path = Some(root.path().join("ledger.json"));
    let server = start_stratum_server(node.handle.clone(), cfg).await.unwrap();
    let peer = NodeIdentity::load_from_file(&id_path).unwrap().peer_id();
    let start = |consent, stop, stats| tokio::spawn(run_reviewed_miner(
        server.local_addr(), beneficiary, "review".into(), 1, 10, stop,
        PeerAuthPolicy { expected_peer_id: Some(peer), ..Default::default() },
        stats, WorkerProfile::Mini, consent,
    ));
    let refusal = start(PoolConsent::Expected(beneficiary), Arc::new(AtomicBool::new(false)),
                        Arc::new(Mutex::new(StratumClientStats::default())));
    assert!(tokio::time::timeout(Duration::from_secs(10), refusal).await
        .unwrap().unwrap().unwrap_err().contains("fallback"));
    let mut old_id = String::new();
    for approve in [false, true] {
        let review = Arc::new(PoolReview::default());
        let stop = Arc::new(AtomicBool::new(false));
        let stats = Arc::new(Mutex::new(StratumClientStats::default()));
        let task = start(PoolConsent::Interactive(review.clone()), stop.clone(), stats.clone());
        let (id, owner) = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if let Some(request) = review.pending() { break request; }
                tokio::time::sleep(Duration::from_millis(30)).await;
            }
        }).await.unwrap();
        assert_eq!(owner, fallback);
        assert_eq!(*stats.lock().unwrap(), StratumClientStats::default());
        assert!(review.approve(&old_id).is_err());
        if approve {
            review.approve(&id).unwrap();
            assert!(review.approve(&id).is_err());
            tokio::time::timeout(Duration::from_secs(10), async {
                while stats.lock().unwrap().jobs_received == 0 {
                    tokio::time::sleep(Duration::from_millis(30)).await;
                }
            }).await.unwrap();
        }
        stop.store(true, Ordering::SeqCst);
        let result = tokio::time::timeout(Duration::from_secs(5), task).await
            .unwrap().unwrap().unwrap();
        if !approve { assert_eq!(result, StratumClientStats::default()); }
        assert!(review.pending().is_none());
        assert!(review.approve(&id).is_err());
        old_id = id;
    }
    server.shutdown().await;
    node.handle.shutdown().await;
}

#[tokio::test]
async fn stop_cancels_an_incomplete_pool_handshake() {
    use std::sync::{Arc, atomic::{AtomicBool, Ordering}};
    use std::time::Duration;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let task = tokio::spawn(upow_node::stratum::run_stratum_miner_with_policy(
        listener.local_addr().unwrap(), Hash384([2; 48]), "cancel".into(), 1, 10,
        stop.clone(), upow_net::PeerAuthPolicy {
            expected_peer_id: Some(upow_net::PeerId([1; 32])), ..Default::default()
        },
    ));
    let (_silent_peer, _) = tokio::time::timeout(Duration::from_secs(3), listener.accept())
        .await.unwrap().unwrap();
    stop.store(true, Ordering::SeqCst);
    let result = tokio::time::timeout(Duration::from_secs(2), task).await.unwrap().unwrap().unwrap();
    assert_eq!(result, upow_node::stratum::StratumClientStats::default());
}
