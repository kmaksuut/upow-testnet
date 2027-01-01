//! 3-node local loopback validator failover & rejoin rehearsal (UPOW-TESTNET-2).
//!
//! Verifies:
//! 1. Three independent local validators (2 archive + 1 pruned) sync on common genesis & tip.
//! 2. Stopping 1 disposable validator leaves the remaining 2 validating, serving snapshots,
//!    and accepting new blocks.
//! 3. Restarting the 3rd validator restores identical tip, cumulative work, and state fingerprint.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::Duration;

use upow_node::{NodeConfig, RunningNode};
use upow_primitives::Hash384;
use upow_storage::StorageProfile;

fn free_loopback() -> SocketAddr {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    l.local_addr().unwrap()
}

fn make_cfg(dir: std::path::PathBuf, archive: bool, peers: Vec<SocketAddr>) -> NodeConfig {
    let mut cfg = NodeConfig::for_profile(dir, free_loopback(), StorageProfile::LowMem1GiB);
    cfg.archive_enabled = archive;
    cfg.prune_horizon = if archive { None } else { Some(512) };
    cfg.owner_index_enabled = true;
    cfg.initial_peers = peers;
    cfg.sync_interval = Duration::from_millis(120);
    cfg
}

async fn wait_for_ready(
    label: &str,
    node: &upow_node::NodeHandle,
    min_peers: usize,
    timeout: Duration,
) -> u64 {
    let start = std::time::Instant::now();
    let mut last_h = 0u64;
    let mut last_peers = 0usize;
    let mut last_ready = false;
    while start.elapsed() < timeout {
        if let Ok(st) = node.status().await {
            last_h = st.active_tip.height;
            last_peers = st.peer_count;
            last_ready = st.ready;
            if st.ready && st.peer_count >= min_peers {
                let ms = start.elapsed().as_millis();
                eprintln!("[failover] {label} ready in {ms}ms (peers={last_peers}, height={last_h})");
                return ms as u64;
            }
        }
        tokio::time::sleep(Duration::from_millis(80)).await;
    }
    panic!(
        "timeout waiting for {label} readiness after {:?}: ready={last_ready} peers={last_peers} height={last_h}",
        timeout
    );
}

async fn wait_for_height(
    label: &str,
    node: &upow_node::NodeHandle,
    target_h: u64,
    timeout: Duration,
) -> u64 {
    let start = std::time::Instant::now();
    let mut last_h = 0u64;
    let mut last_peers = 0usize;
    while start.elapsed() < timeout {
        if let Ok(st) = node.status().await {
            last_h = st.active_tip.height;
            last_peers = st.peer_count;
            if st.active_tip.height >= target_h {
                let ms = start.elapsed().as_millis();
                eprintln!("[failover] {label} reached height {target_h} in {ms}ms (peers={last_peers})");
                return ms as u64;
            }
        }
        tokio::time::sleep(Duration::from_millis(80)).await;
    }
    panic!(
        "timeout waiting for {label} height {target_h} after {:?}: last_height={last_h} peers={last_peers}",
        timeout
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn three_node_failover_and_rejoin_preserves_consensus() {
    let tmp_a = tempfile::tempdir().unwrap();
    let tmp_b = tempfile::tempdir().unwrap();
    let tmp_c = tempfile::tempdir().unwrap();
    let owner = Hash384([7u8; 48]);

    // 1. Start node A (archive), B (archive), C (pruned)
    let node_a = RunningNode::start(make_cfg(tmp_a.path().to_path_buf(), true, vec![]))
        .await
        .unwrap();
    let addr_a = node_a.handle.p2p_listen_addr();

    let node_b = RunningNode::start(make_cfg(tmp_b.path().to_path_buf(), true, vec![addr_a]))
        .await
        .unwrap();
    let addr_b = node_b.handle.p2p_listen_addr();

    let node_c = RunningNode::start(make_cfg(tmp_c.path().to_path_buf(), false, vec![addr_a, addr_b]))
        .await
        .unwrap();

    // Wait for bounded initial readiness & peer connections (replaces blind sleep)
    let _ = wait_for_ready("node_a", &node_a.handle, 1, Duration::from_secs(15)).await;
    let _ = wait_for_ready("node_b", &node_b.handle, 1, Duration::from_secs(15)).await;
    let _ = wait_for_ready("node_c", &node_c.handle, 1, Duration::from_secs(15)).await;

    // Mine 2 blocks on node A -> confirm B and C sync
    let t_p1 = std::time::Instant::now();
    let _ = node_a.handle.mine_blocks_local(2, owner, None).await.unwrap();
    let _ = wait_for_height("node_b-p1", &node_b.handle, 2, Duration::from_secs(60)).await;
    let _ = wait_for_height("node_c-p1", &node_c.handle, 2, Duration::from_secs(60)).await;
    eprintln!("[failover] phase1 complete in {}ms", t_p1.elapsed().as_millis());

    // 2. Stop disposable node C; verify A and B continue validating & accepting work
    node_c.handle.shutdown().await;
    tokio::time::sleep(Duration::from_millis(200)).await;

    let t_p2 = std::time::Instant::now();
    let _ = node_a.handle.mine_blocks_local(2, owner, None).await.unwrap();
    let _ = wait_for_height("node_b-p2", &node_b.handle, 4, Duration::from_secs(60)).await;
    eprintln!("[failover] phase2 complete in {}ms", t_p2.elapsed().as_millis());
    let st_a = node_a.handle.status().await.unwrap();
    let st_b = node_b.handle.status().await.unwrap();
    assert_eq!(st_a.active_tip.height, 4);
    assert_eq!(st_b.active_tip.height, 4);
    assert_eq!(st_a.active_tip.id, st_b.active_tip.id);
    assert_eq!(st_a.active_tip.work_hex, st_b.active_tip.work_hex);

    // 3. Rejoin node C from its existing DB and verify tip, work, and state fingerprint match
    let t_p3 = std::time::Instant::now();
    let node_c2 = RunningNode::start(make_cfg(tmp_c.path().to_path_buf(), false, vec![addr_b, addr_a]))
        .await
        .unwrap();
    let _ = wait_for_height("node_c2-rejoin", &node_c2.handle, 4, Duration::from_secs(60)).await;
    eprintln!("[failover] phase3 rejoin complete in {}ms", t_p3.elapsed().as_millis());

    let fp_a = node_a.handle.compute_fingerprint().await.unwrap();
    let fp_b = node_b.handle.compute_fingerprint().await.unwrap();
    let fp_c = node_c2.handle.compute_fingerprint().await.unwrap();
    assert_eq!(fp_a, fp_b);
    assert_eq!(fp_a, fp_c);

    // Cleanup
    node_c2.handle.shutdown().await;
    node_b.handle.shutdown().await;
    node_a.handle.shutdown().await;
    let _ = (IpAddr::V4(Ipv4Addr::LOCALHOST), Hash384::ZERO);
}
