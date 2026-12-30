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
