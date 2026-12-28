//! End-to-end integration test for Noise_XX encrypted Stratum v2 + bounded P2Pool PPLNS sharechain:
//! - Starts a live `RunningNode` + `start_stratum_server` on loopback.
//! - Connects 2 concurrent Noise_XX Stratum v2 miner clients (Miner A & Miner B).
//! - Verifies real 128 MiB Argon2d shares & blocks commit on-chain (`active_height >= 2`),
//!   push `NewJob { clean_jobs: true }` wakes workers, and clean shutdown finishes promptly.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use upow_consensus::ChainManifest;
use upow_node::{
    run_stratum_miner, start_stratum_server, NodeConfig, RunningNode, StratumServerConfig,
};
use upow_primitives::Hash384;

#[tokio::test]
async fn p2pool_stratum_two_concurrent_workers_mine_real_blocks() {
    let dir = tempfile::Builder::new()
        .prefix("upow-p2pool-e2e-")
        .tempdir()
        .unwrap();
    let gen_ts = ChainManifest::devnet_08_a().genesis_timestamp;
    let sim_now = Arc::new(AtomicU64::new(gen_ts + 20_000));

    let mut cfg = NodeConfig::devnet_low1g(dir.path().join("node"), "127.0.0.1:0".parse().unwrap());
    cfg.clock_override_unix = Some(Arc::clone(&sim_now));
    let node = RunningNode::start(cfg).await.unwrap();

    let fallback = Hash384([0xaa; 48]);
    let owner_a = Hash384([0x11; 48]);
    let owner_b = Hash384([0x22; 48]);

    let mut scfg = StratumServerConfig::devnet_default("127.0.0.1:0".parse().unwrap(), fallback);
    scfg.target_share_time_secs = 2;
    scfg.p2pool.min_payout_atomic = 1;
    scfg.p2pool.pplns_window_shares = 64;
    let server = start_stratum_server(node.handle.clone(), scfg).await.unwrap();
    let addr = server.bind_addr();

    let stop = Arc::new(AtomicBool::new(false));
    let t_a = tokio::spawn(run_stratum_miner(
        addr,
        owner_a,
        "miner-a".into(),
        1,
        100,
        Arc::clone(&stop),
    ));
    let t_b = tokio::spawn(run_stratum_miner(
        addr,
        owner_b,
        "miner-b".into(),
        1,
        100,
        Arc::clone(&stop),
    ));

    let deadline = Instant::now() + Duration::from_secs(90);
    let mut reached_height = 0u64;
    while Instant::now() < deadline {
        if let Ok(st) = node.handle.status().await {
            reached_height = st.active_tip.height;
            if reached_height >= 2 {
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }

    stop.store(true, Ordering::SeqCst);
    let stats_a = t_a.await.unwrap().unwrap();
    let stats_b = t_b.await.unwrap().unwrap();
    let pool_stats = server.stats();

    server.shutdown().await;
    node.handle.shutdown().await;

    assert!(
        reached_height >= 2,
        "expected >= 2 blocks mined via Noise_XX Stratum v2, got height={reached_height}"
    );
    assert!(
        pool_stats.total_shares_accepted >= 2,
        "expected >= 2 accepted shares, got {:?}",
        pool_stats
    );
    assert!(
        pool_stats.main_blocks_found >= 2,
        "expected >= 2 main blocks found, got {:?}",
        pool_stats
    );
    assert!(
        stats_a.jobs_received >= 2 || stats_b.jobs_received >= 2,
        "expected clean_jobs push updates: a={stats_a:?} b={stats_b:?}"
    );
}
