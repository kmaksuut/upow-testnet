//! Offline fixtures. No connection to any configured validator, wallet or public peer.
use tokio::net::{TcpListener, TcpStream};
use upow_consensus::ChainManifest;
use upow_node::sharechain::{Anchor, Chain, Share};
use upow_node::NodeIdentity;
use upow_pow::ConsensusPowScratch;
use upow_primitives::{Hash384, Target256};

fn anchor() -> Anchor {
    let m = ChainManifest::active_network();
    Anchor {
        pool: Hash384([7; 48]),
        policy_epoch: 1,
        tip: m.genesis_id,
        height: 0,
        median_time: m.genesis_timestamp,
        target: Target256::POW_LIMIT,
    }
}
fn fixture(chain: &Chain, owner: u8, now: u64) -> Share {
    let mut share = chain.proposal(Hash384([owner; 48]), now);
    share.nonce = match owner {
        1 => 4,
        2 => 42,
        3 => 73,
        _ => unreachable!(),
    };
    share
}

async fn pair(
    a: &mut Chain,
    b: &mut Chain,
    x: &NodeIdentity,
    y: &NodeIdentity,
    now: u64,
    sa: &mut ConsensusPowScratch,
    sb: &mut ConsensusPowScratch,
) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (a_conn, b_conn) = tokio::join!(
        listener.accept(),
        TcpStream::connect(listener.local_addr().unwrap())
    );
    let (ra, rb) = tokio::join!(
        a.exchange(a_conn.unwrap().0, true, x, y.peer_id(), now, sa),
        b.exchange(b_conn.unwrap(), false, y, x.peer_id(), now, sb)
    );
    ra.unwrap();
    rb.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn three_pinned_operators_partition_replay_restart_and_reanchor() {
    let local = anchor();
    let now = local.median_time + 1;
    let (mut a, mut b, mut c) = (
        Chain::new(local).unwrap(),
        Chain::new(local).unwrap(),
        Chain::new(local).unwrap(),
    );
    let (x, y, z) = (
        NodeIdentity::generate().unwrap(),
        NodeIdentity::generate().unwrap(),
        NodeIdentity::generate().unwrap(),
    );
    let mut sa = ConsensusPowScratch::try_new_pilot().unwrap();
    let mut sb = ConsensusPowScratch::try_new_pilot().unwrap();
    let (da, db, dc) = (
        tempfile::tempdir().unwrap(),
        tempfile::tempdir().unwrap(),
        tempfile::tempdir().unwrap(),
    );
    let first = fixture(&a, 1, now);
    let competitor = fixture(&b, 2, now);
    a.accept(vec![first.clone()], now, &mut sa).unwrap();
    b.accept(vec![competitor.clone()], now, &mut sb).unwrap();
    let tie = a.tip().min(b.tip());
    pair(&mut a, &mut b, &x, &y, now, &mut sa, &mut sb).await;
    assert_eq!(a.tip(), tie);
    assert_eq!(b.tip(), tie);
    a.persist(&da.path().join("shares")).unwrap();
    drop(a);
    drop(x);
    let child = fixture(&b, 3, now);
    b.accept(vec![child.clone()], now, &mut sb).unwrap();
    b.persist(&db.path().join("shares")).unwrap();
    let empty = c.tip();
    assert!(c.accept(vec![child.clone()], now, &mut sa).is_err());
    assert_eq!(c.tip(), empty);
    pair(&mut b, &mut c, &y, &z, now, &mut sb, &mut sa).await;
    c.accept(vec![child.clone(), competitor, first], now, &mut sa)
        .unwrap();
    assert_eq!(c.len(), 3);
    assert_eq!(c.tip(), b.tip());
    assert_eq!(c.payout_preview(), b.payout_preview());
    assert_eq!(c.checkpoint().unwrap(), b.checkpoint().unwrap());
    let saved = dc.path().join("shares");
    c.persist(&saved).unwrap();
    let mut restored = Chain::restore(local, &saved, now, &mut sa).unwrap();
    assert_eq!(restored.tip(), b.tip());
    assert_eq!(b.tip().to_hex(), "d2556b2d92aafcec1ac422c8a28386173af04d4711059df04f3c2ed543c0e641625560d515ac32bebc5c17f403bb5891");
    restored.retain_canonical();
    assert_eq!(restored.len(), 2);
    let alt = Anchor {
        tip: Hash384([5; 48]),
        ..local
    };
    assert!(Chain::restore(alt, &saved, now, &mut sa).is_err());
    restored.reanchor(alt).unwrap();
    assert!(restored.is_empty() && restored.payout_preview().is_empty());
    assert!(restored.accept(vec![child], now, &mut sa).is_err());
    std::fs::write(&saved, b"interrupted").unwrap();
    assert!(Chain::restore(local, &saved, now, &mut sa).is_err());
}
