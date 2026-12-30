//! P0 regression tests for peer liveness probes, validated chain agreement,
//! and the upow-health-v1 contract.

use std::net::{IpAddr, Ipv4Addr};
use std::time::{Duration, Instant};

use upow_consensus::ChainManifest;
use upow_net::{HelloMsg, PeerId, PeerLimits, PeerRegistry, P2P_PROTOCOL_VERSION, SERVICE_ARCHIVE};
use upow_primitives::{Hash384, U512};

fn make_hello(manifest: &ChainManifest, height: u64, work: u64, unix_time: u64) -> HelloMsg {
    HelloMsg {
        protocol_version: P2P_PROTOCOL_VERSION,
        chain_id: manifest.chain_id,
        genesis_id: manifest.genesis_id,
        services: SERVICE_ARCHIVE,
        tip_id: Hash384::ZERO,
        tip_height: height,
        tip_work: U512::from_u64(work),
        pruned_below_height: 0,
        nonce: 42,
        unix_time_advisory: unix_time,
    }
}

#[test]
fn pong_challenge_and_quiet_chain_agreement_keep_peer_fresh() {
    let manifest = ChainManifest::active_network();
    let local_id = PeerId([1u8; 32]);
    let remote_id = PeerId([2u8; 32]);
    let mut reg = PeerRegistry::new(
        local_id,
        manifest.chain_id,
        manifest.genesis_id,
        PeerLimits::desktop(),
    );
    let t0 = Instant::now();
    let ip = IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1));
    reg.admit_peer(remote_id, ip, true, &make_hello(&manifest, 740, 1000, 1_800_000_000), t0)
        .unwrap();

    // Advance monotonic clock past 180s, 600s, 1800s, 44908s without new blocks.
    // Issue a matching ping challenge and verify matched Pong refreshes transport liveness,
    // while unmatched Pong does NOT refresh liveness.
    let t_unmatched = t0 + Duration::from_secs(200);
    reg.issue_ping(remote_id, 0xABCD, t_unmatched);
    assert!(!reg.record_pong(remote_id, 0xDEAD, t_unmatched + Duration::from_secs(1), 1_800_000_201));
    assert!(reg.record_pong(remote_id, 0xABCD, t_unmatched + Duration::from_secs(2), 1_800_000_202));

    // Without a recent pong, advancing 44,908s MUST mark transport unresponsive (fail-safe).
    let t_chain = t0 + Duration::from_secs(44_908);
    assert!(!reg.has_responsive_peer(t_chain, Duration::from_secs(180)));

    // Once the quiet peer answers a matched ping AND confirms compatible empty Headers,
    // both transport liveness and chain agreement are fresh even with zero new blocks.
    reg.issue_ping(remote_id, 0x1234, t_chain);
    assert!(reg.record_pong(remote_id, 0x1234, t_chain + Duration::from_secs(1), 1_800_044_909));
    reg.record_chain_check_agreement(remote_id, t_chain + Duration::from_secs(1), 1_800_044_909, true);
    assert!(reg.has_responsive_peer(t_chain + Duration::from_secs(5), Duration::from_secs(180)));
    assert!(reg.has_fresh_chain_agreement(t_chain + Duration::from_secs(5), Duration::from_secs(180)));

    // Verify stale detection after 181s of silence with no new pong.
    assert!(!reg.has_responsive_peer(t_chain + Duration::from_secs(182), Duration::from_secs(180)));
    assert!(!reg.has_fresh_chain_agreement(t_chain + Duration::from_secs(182), Duration::from_secs(180)));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_validator_isolation_stops_work_and_reconnect_recovers() {
    use std::net::SocketAddr;
    use upow_node::{NodeConfig, RunningNode};
    use upow_storage::StorageProfile;

    let free = || -> SocketAddr {
        std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
    };

    let tmp_a = tempfile::tempdir().unwrap();
    let tmp_b = tempfile::tempdir().unwrap();
    let owner = Hash384([0x33; 48]);

    let mut cfg_a = NodeConfig::for_profile(tmp_a.path().to_path_buf(), free(), StorageProfile::LowMem1GiB);
    cfg_a.archive_enabled = true;
    cfg_a.sync_interval = Duration::from_millis(120);
    let node_a = RunningNode::start(cfg_a).await.unwrap();
    let addr_a = node_a.handle.p2p_listen_addr();

    let mut cfg_b = NodeConfig::for_profile(tmp_b.path().to_path_buf(), free(), StorageProfile::LowMem1GiB);
    cfg_b.archive_enabled = true;
    cfg_b.sync_interval = Duration::from_millis(120);
    let node_b = RunningNode::start(cfg_b).await.unwrap();

    // Isolated initially: read_ready=true, work_ready=false, no_peers, issue_mining_job fails closed
    let st_iso = node_b.handle.status().await.unwrap();
    assert!(st_iso.health.read_ready);
    assert!(!st_iso.health.work_ready);
    assert_eq!(st_iso.health.stale_reason, "no_peers");
    assert!(node_b.handle.issue_mining_job(owner, 30, 16).await.is_err());

    // Connect B -> A: work_ready becomes true & job issuance succeeds
    node_b.handle.dial_peer(addr_a).await.unwrap();
    tokio::time::sleep(Duration::from_millis(250)).await;
    let st_conn = node_b.handle.status().await.unwrap();
    assert_eq!(st_conn.peer_count, 1);
    assert!(st_conn.health.work_ready, "expected work_ready=true, got {:?}", st_conn.health);
    assert!(!st_conn.health.stale);
    assert!(node_b.handle.issue_mining_job(owner, 30, 16).await.is_ok());

    // Disconnect peer: read_ready stays true, work_ready immediately false, job issuance stops
    node_b.handle.disconnect_all_peers();
    tokio::time::sleep(Duration::from_millis(150)).await;
    let st_drop = node_b.handle.status().await.unwrap();
    assert!(st_drop.health.read_ready);
    assert!(!st_drop.health.work_ready);
    assert_eq!(st_drop.health.stale_reason, "no_peers");
    assert!(node_b.handle.issue_mining_job(owner, 30, 16).await.is_err());

    // Reconnect: work_ready & job issuance recover automatically
    node_b.handle.dial_peer(addr_a).await.unwrap();
    tokio::time::sleep(Duration::from_millis(250)).await;
    let st_rec = node_b.handle.status().await.unwrap();
    assert!(st_rec.health.work_ready);
    assert!(!st_rec.health.stale);
    assert!(node_b.handle.issue_mining_job(owner, 30, 16).await.is_ok());

    node_b.handle.shutdown().await;
    node_a.handle.shutdown().await;
}
