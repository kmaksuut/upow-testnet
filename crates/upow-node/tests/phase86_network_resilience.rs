//! Phase 8.6C controlled 5-node network resilience test (`86-C01`):
//! - Mixed topology: archive (`A`, `B`), pruned (`C`), pruned + owner-index-disabled (`D`),
//!   and tight-spool-cap node (`E`, `spool_max_bytes = 256`).
//! - Disconnect & reconnect convergence, partial peer loss (stopping `A` while `B` serves `C`/`D`),
//!   competing-branch heavier-work reorg (`A` mines competing branch before syncing to `B`),
//!   individual node restart (`C` preserves tip & `UPOW-STATE-FP-v1`), and bounded tight-spool handling.

use std::path::PathBuf;
use std::sync::atomic::AtomicU64;
use std::sync::Arc;
use std::time::{Duration, Instant};

use upow_consensus::ChainManifest;
use upow_node::{NodeConfig, NodeHandle, RunningNode};
use upow_primitives::Hash384;

fn make_cfg(
    dir: PathBuf,
    archive: bool,
    prune_horizon: Option<u64>,
    owner_index: bool,
    spool_max_bytes: u64,
    clock_unix: u64,
) -> NodeConfig {
    let mut cfg = NodeConfig::devnet_low1g(dir, "127.0.0.1:0".parse().unwrap());
    cfg.archive_enabled = archive;
    cfg.prune_horizon = prune_horizon;
    cfg.owner_index_enabled = owner_index;
    cfg.spool_max_bytes = spool_max_bytes;
    cfg.sync_interval = Duration::from_millis(120);
    cfg.clock_override_unix = Some(Arc::new(AtomicU64::new(clock_unix)));
    cfg
}

async fn wait_for_tip(nodes: &[&NodeHandle], expected_id: &str, timeout: Duration) {
    let start = Instant::now();
    loop {
        let mut ok = true;
        let mut summary = Vec::new();
        for n in nodes {
            let st = n.status().await.unwrap();
            summary.push(format!(
                "{}:{}",
                st.active_tip.height,
                &st.active_tip.id[..8]
            ));
            if st.active_tip.id != expected_id {
                ok = false;
            }
        }
        if ok {
            return;
        }
        if start.elapsed() > timeout {
            panic!(
                "timed out waiting for tip {}; got {summary:?}",
                &expected_id[..8]
            );
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
}

#[tokio::test]
async fn c01_five_node_disconnect_restart_reorg_peer_loss_and_tight_spool() {
    let dir = tempfile::Builder::new()
        .prefix("upow-86c-")
        .tempdir()
        .unwrap();
    let gen_ts = ChainManifest::devnet_08_a().genesis_timestamp;
    let clock = gen_ts + 50_000;

    let node_a = RunningNode::start(make_cfg(
        dir.path().join("a"),
        true,
        None,
        true,
        64 * 1024 * 1024,
        clock,
    ))
    .await
    .unwrap();
    let node_b = RunningNode::start(make_cfg(
        dir.path().join("b"),
        true,
        None,
        true,
        64 * 1024 * 1024,
        clock,
    ))
    .await
    .unwrap();
    let node_c = RunningNode::start(make_cfg(
        dir.path().join("c"),
        false,
        Some(3),
        true,
        64 * 1024 * 1024,
        clock,
    ))
    .await
    .unwrap();
    let node_d = RunningNode::start(make_cfg(
        dir.path().join("d"),
        false,
        Some(3),
        false,
        64 * 1024 * 1024,
        clock,
    ))
    .await
    .unwrap();
    let node_e = RunningNode::start(make_cfg(
        dir.path().join("e"),
        true,
        None,
        true,
        256, // Deliberately tighter than a single full block body!
        clock,
    ))
    .await
    .unwrap();

    // Connect A <-> B <-> C <-> D
    node_b
        .handle
        .dial_peer(node_a.handle.p2p_listen_addr())
        .await
        .unwrap();
    node_c
        .handle
        .dial_peer(node_a.handle.p2p_listen_addr())
        .await
        .unwrap();
    node_d
        .handle
        .dial_peer(node_b.handle.p2p_listen_addr())
        .await
        .unwrap();

    // 1. Mine 4 real 128 MiB blocks on A and verify A, B, C, D converge.
    let miner_a = Hash384([0x1a; 48]);
    let miner_b = Hash384([0x2b; 48]);
    node_a
        .handle
        .mine_blocks_local(4, miner_a, Some(gen_ts + 120))
        .await
        .unwrap();
    let tip4 = node_a.handle.chain_tip().await.unwrap().active_tip.id;
    wait_for_tip(
        &[
            &node_a.handle,
            &node_b.handle,
            &node_c.handle,
            &node_d.handle,
        ],
        &tip4,
        Duration::from_secs(30),
    )
    .await;
    let fp4 = node_a.handle.compute_fingerprint().await.unwrap();
    assert_eq!(node_b.handle.compute_fingerprint().await.unwrap(), fp4);
    assert_eq!(node_c.handle.compute_fingerprint().await.unwrap(), fp4);
    assert_eq!(node_d.handle.compute_fingerprint().await.unwrap(), fp4);

    // 2. Disconnect all peers (partition) & partial peer loss: A mines 1 competing block,
    //    B mines 3 heavier blocks. A is shut down temporarily so C/D can only sync from B!
    node_a.handle.disconnect_all_peers();
    node_b.handle.disconnect_all_peers();
    node_c.handle.disconnect_all_peers();
    node_d.handle.disconnect_all_peers();
    tokio::time::sleep(Duration::from_millis(200)).await;

    node_a
        .handle
        .mine_blocks_local(1, miner_a, Some(gen_ts + 900))
        .await
        .unwrap();
    let tip_a_fork = node_a.handle.chain_tip().await.unwrap().active_tip;
    assert_eq!(tip_a_fork.height, 5);
    node_a.handle.shutdown().await; // Simulate partial peer loss!

    node_b
        .handle
        .mine_blocks_local(3, miner_b, Some(gen_ts + 1_200))
        .await
        .unwrap();
    let tip_b_heavy = node_b.handle.chain_tip().await.unwrap().active_tip;
    assert_eq!(tip_b_heavy.height, 7);
    let fp_b_heavy = node_b.handle.compute_fingerprint().await.unwrap();

    // C and D reconnect ONLY to B (without A) and converge to height 7!
    node_c
        .handle
        .dial_peer(node_b.handle.p2p_listen_addr())
        .await
        .unwrap();
    node_d
        .handle
        .dial_peer(node_b.handle.p2p_listen_addr())
        .await
        .unwrap();
    wait_for_tip(
        &[&node_b.handle, &node_c.handle, &node_d.handle],
        &tip_b_heavy.id,
        Duration::from_secs(30),
    )
    .await;
    assert_eq!(
        node_c.handle.compute_fingerprint().await.unwrap(),
        fp_b_heavy
    );
    assert_eq!(
        node_d.handle.compute_fingerprint().await.unwrap(),
        fp_b_heavy
    );

    // 3. Restart pruned node C cleanly from disk -> exact tip & FP preserved!
    node_c.handle.shutdown().await;
    let node_c2 = RunningNode::start(make_cfg(
        dir.path().join("c"),
        false,
        Some(3),
        true,
        64 * 1024 * 1024,
        clock,
    ))
    .await
    .unwrap();
    assert_eq!(
        node_c2.handle.chain_tip().await.unwrap().active_tip.id,
        tip_b_heavy.id
    );
    assert_eq!(
        node_c2.handle.compute_fingerprint().await.unwrap(),
        fp_b_heavy
    );

    // 4. Restart A (on losing fork height 5), connect to B -> MUST reorg cleanly to B (height 7)!
    let node_a2 = RunningNode::start(make_cfg(
        dir.path().join("a"),
        true,
        None,
        true,
        64 * 1024 * 1024,
        clock,
    ))
    .await
    .unwrap();
    assert_eq!(
        node_a2.handle.chain_tip().await.unwrap().active_tip.id,
        tip_a_fork.id
    );
    node_a2
        .handle
        .dial_peer(node_b.handle.p2p_listen_addr())
        .await
        .unwrap();
    wait_for_tip(
        &[
            &node_a2.handle,
            &node_b.handle,
            &node_c2.handle,
            &node_d.handle,
        ],
        &tip_b_heavy.id,
        Duration::from_secs(30),
    )
    .await;
    assert_eq!(
        node_a2.handle.compute_fingerprint().await.unwrap(),
        fp_b_heavy
    );

    // 5. Connect tight-spool node E to B -> MUST stay responsive, never panic, never corrupt tip!
    node_e
        .handle
        .dial_peer(node_b.handle.p2p_listen_addr())
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(800)).await;
    let st_e = node_e.handle.status().await.unwrap();
    assert!(st_e.ready && !st_e.poisoned);
    assert!(st_e.spool_used_bytes <= st_e.spool_max_bytes);

    node_e.handle.shutdown().await;
    node_d.handle.shutdown().await;
    node_c2.handle.shutdown().await;
    node_b.handle.shutdown().await;
    node_a2.handle.shutdown().await;
}
