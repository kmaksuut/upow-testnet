//! Phase 8.8B/8.8A integration regressions (`88-B01`, `88-A03` visibility):
//! - Reproduces the Phase 8.7 `vout=0` false-reorg bug and proves `get_tx_status` keeps
//!   confirmed transfers `confirmed` after the recipient spends `vout=0` (both before and
//!   after first query).
//! - Proves real competing-branch heavier-work reorg reports `hint_block_on_active_chain=false`
//!   and distinguishes reverted vs re-confirmed vs unknown tx.
//! - Proves pruning errors (`prune_now(100)` < `MIN_PRUNE_HORIZON`) are surfaced in logs,
//!   `NodeStatusView`, and `StorageStatusView`, and `last_prune_error` clears on success.

use std::path::PathBuf;
use std::sync::atomic::AtomicU64;
use std::sync::Arc;
use std::time::{Duration, Instant};

use upow_consensus::{ChainManifest, UtxoRecord};
use upow_node::{NodeConfig, NodeHandle, RunningNode};
use upow_primitives::{Hash256, Hash384, OutPoint, DEVNET_CHAIN_ID_BYTES};
use upow_wallet::{prepare_transfer_plan, sign_transfer_plan, AddressNetwork, WalletKeystore};

const FEE: u64 = 100_000;

fn make_cfg(dir: PathBuf, clock_unix: u64) -> NodeConfig {
    let mut cfg = NodeConfig::devnet_low1g(dir, "127.0.0.1:0".parse().unwrap());
    cfg.archive_enabled = true;
    cfg.prune_horizon = None;
    cfg.owner_index_enabled = true;
    cfg.sync_interval = Duration::from_millis(100);
    cfg.clock_override_unix = Some(Arc::new(AtomicU64::new(clock_unix)));
    cfg
}

fn build_signed_tx(
    sender: &WalletKeystore,
    recipient_addr: &str,
    utxo_op: OutPoint,
    utxo_rec: UtxoRecord,
    spend_height: u64,
    amount: u64,
) -> (Vec<u8>, Hash384) {
    let plan = prepare_transfer_plan(
        AddressNetwork::Devnet,
        Hash256(DEVNET_CHAIN_ID_BYTES),
        spend_height.saturating_sub(1),
        &[(utxo_op, utxo_rec)],
        sender.owner,
        recipient_addr,
        amount,
        FEE,
        0,
    )
    .expect("prepare_transfer_plan");
    let pkt = sign_transfer_plan(sender.keypair(), &plan).expect("sign_transfer_plan");
    let raw = hex::decode(&pkt.raw_tx_hex).expect("hex decode raw tx");
    let tid = Hash384::from_hex(&pkt.txid_hex).expect("parse txid");
    (raw, tid)
}

async fn first_utxo_for(node: &NodeHandle, owner: Hash384) -> (OutPoint, UtxoRecord) {
    let page = node.list_owner_utxos(owner, 50, None).await.unwrap();
    let item = page.items.first().expect("expected at least one UTXO");
    let op = OutPoint {
        txid: Hash384::from_hex(&item.txid).unwrap(),
        output_index: item.vout,
    };
    let rec = UtxoRecord {
        amount: item.amount_atomic.parse().unwrap(),
        owner,
        created_height: item.created_height,
        is_coinbase: item.is_coinbase,
    };
    (op, rec)
}

async fn wait_for_tip(node: &NodeHandle, expected_id: &str, timeout: Duration) {
    let start = Instant::now();
    loop {
        let st = node.status().await.unwrap();
        if st.active_tip.id == expected_id {
            return;
        }
        assert!(
            start.elapsed() < timeout,
            "timed out waiting for tip {} (got {}@{})",
            &expected_id[..8],
            st.active_tip.height,
            &st.active_tip.id[..8]
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[tokio::test]
async fn tx_lifecycle_survives_recipient_spend_and_detects_real_reorg() {
    let dir = tempfile::Builder::new()
        .prefix("upow-88b-")
        .tempdir()
        .unwrap();
    let gen_ts = ChainManifest::devnet_08_a().genesis_timestamp;
    let clock = gen_ts + 80_000;

    let alice = WalletKeystore::generate(AddressNetwork::Devnet).unwrap();
    let bob = WalletKeystore::generate(AddressNetwork::Devnet).unwrap();
    let carol = WalletKeystore::generate(AddressNetwork::Devnet).unwrap();

    let node_a = RunningNode::start(make_cfg(dir.path().join("a"), clock))
        .await
        .unwrap();
    let node_b = RunningNode::start(make_cfg(dir.path().join("b"), clock))
        .await
        .unwrap();

    // Mine 102 blocks on A so block 1's coinbase (10 UPOW) is mature for spending at height 103.
    let _ids = node_a
        .handle
        .mine_blocks_local(102, alice.owner, Some(gen_ts + 120))
        .await
        .unwrap();
    let common_tip_id = node_a.handle.status().await.unwrap().active_tip.id;

    // Sync B to A (height 102).
    node_b
        .handle
        .dial_peer(node_a.handle.p2p_listen_addr())
        .await
        .unwrap();
    wait_for_tip(&node_b.handle, &common_tip_id, Duration::from_secs(30)).await;

    // Verify pruning error visibility (keep_recent=100 < 512).
    let prune_err = node_a.handle.prune_now(100).await;
    assert!(prune_err.is_err(), "prune_now(100) must fail");
    let st_err = node_a.handle.status().await.unwrap();
    assert_eq!(st_err.prune_error_count, 1);
    assert!(st_err.last_prune_error.is_some());
    assert!(st_err.last_error.is_some());
    let ss_err = node_a.handle.storage_status().await.unwrap();
    assert_eq!(ss_err.prune_error_count, 1);
    assert!(ss_err.last_prune_error.is_some());

    // Valid prune_now(512) clears last_prune_error while keeping cumulative error count.
    node_a.handle.prune_now(512).await.unwrap();
    let st_clr = node_a.handle.status().await.unwrap();
    assert_eq!(st_clr.prune_error_count, 1);
    assert!(st_clr.last_prune_error.is_none());

    // Stop node_a and keep node_b isolated for fork tests later; first test recipient spend on node_a.
    node_b.handle.shutdown().await;

    // tx1: Alice -> Bob (5 UPOW), mined in block 103.
    // Pick two MATURE coinbase UTXOs (`created_height <= 2` since maturity is 100 blocks at h=103).
    let mut mature_utxos = Vec::new();
    let mut cur: Option<String> = None;
    while mature_utxos.len() < 2 {
        let page = node_a
            .handle
            .list_owner_utxos(alice.owner, 256, cur)
            .await
            .unwrap();
        for it in page.items {
            if it.created_height <= 2 {
                mature_utxos.push(it);
                if mature_utxos.len() == 2 {
                    break;
                }
            }
        }
        cur = page.next_cursor;
        if cur.is_none() {
            break;
        }
    }
    assert_eq!(mature_utxos.len(), 2, "expected 2 mature coinbase UTXOs");
    let mature_1 = &mature_utxos[0];
    let mature_2 = &mature_utxos[1];
    let op1 = OutPoint {
        txid: Hash384::from_hex(&mature_1.txid).unwrap(),
        output_index: mature_1.vout,
    };
    let rec1 = UtxoRecord {
        amount: mature_1.amount_atomic.parse().unwrap(),
        owner: alice.owner,
        created_height: mature_1.created_height,
        is_coinbase: mature_1.is_coinbase,
    };
    let (tx1_raw, tx1_id) = build_signed_tx(&alice, &bob.address, op1, rec1, 103, 500_000_000);
    node_a.handle.submit_raw_tx(tx1_raw, None).await.unwrap();

    // Pending in mempool before mining.
    let lc_pend = node_a
        .handle
        .get_tx_status(tx1_id, None, None, Some(102))
        .await
        .unwrap();
    assert_eq!(lc_pend.status, "pending");
    assert!(lc_pend.in_mempool);

    let b103_ids = node_a
        .handle
        .mine_blocks_local(1, alice.owner, Some(gen_ts + 20_000))
        .await
        .unwrap();
    let b103_hex = b103_ids[0].to_hex();

    // Confirmed at height 103 before recipient spends vout=0.
    let lc_conf1 = node_a
        .handle
        .get_tx_status(tx1_id, None, None, Some(102))
        .await
        .unwrap();
    assert_eq!(lc_conf1.status, "confirmed");
    assert_eq!(lc_conf1.block_id.as_deref(), Some(b103_hex.as_str()));
    assert_eq!(lc_conf1.block_height, Some(103));
    assert_eq!(lc_conf1.confirmations, 1);

    // Bob spends tx1's vout=0 output to Carol in block 104!
    let (bob_op, bob_rec) = first_utxo_for(&node_a.handle, bob.owner).await;
    assert_eq!(bob_op.txid, tx1_id);
    assert_eq!(bob_op.output_index, 0);
    let (tx_bob_spend, tx_bob_spend_id) =
        build_signed_tx(&bob, &carol.address, bob_op, bob_rec, 104, 400_000_000);
    node_a
        .handle
        .submit_raw_tx(tx_bob_spend, None)
        .await
        .unwrap();
    node_a
        .handle
        .mine_blocks_local(1, alice.owner, Some(gen_ts + 20_120))
        .await
        .unwrap();

    // Reproduce Phase 8.7 root cause: vout=0 of tx1 is NOW GONE from UTXO set!
    let utxo_check = node_a
        .handle
        .get_utxo(OutPoint {
            txid: tx1_id,
            output_index: 0,
        })
        .await
        .unwrap();
    assert!(
        utxo_check.is_none(),
        "Phase 8.7 bug precondition: recipient spent vout=0 so UTXO lookup returns None"
    );

    // New endpoint MUST keep tx1 confirmed at exact block 103 with 2 confirmations!
    let lc_after_spend = node_a
        .handle
        .get_tx_status(tx1_id, Some(b103_ids[0]), Some(103), Some(102))
        .await
        .unwrap();
    assert_eq!(lc_after_spend.status, "confirmed");
    assert_eq!(lc_after_spend.block_id.as_deref(), Some(b103_hex.as_str()));
    assert_eq!(lc_after_spend.confirmations, 2);
    assert_eq!(lc_after_spend.hint_block_on_active_chain, Some(true));

    // tx2: spend-before-first-poll regression (Carol immediately spends Bob's output before tx_bob_spend is queried).
    let (carol_op, carol_rec) = first_utxo_for(&node_a.handle, carol.owner).await;
    assert_eq!(carol_op.txid, tx_bob_spend_id);
    let (tx_carol_spend, _) = build_signed_tx(
        &carol,
        &alice.address,
        carol_op,
        carol_rec,
        105,
        300_000_000,
    );
    node_a
        .handle
        .submit_raw_tx(tx_carol_spend, None)
        .await
        .unwrap();
    node_a
        .handle
        .mine_blocks_local(1, alice.owner, Some(gen_ts + 20_240))
        .await
        .unwrap();

    // First-ever query for tx_bob_spend_id after its vout=0 was already spent -> MUST be confirmed!
    let lc_spend_before_poll = node_a
        .handle
        .get_tx_status(tx_bob_spend_id, None, None, Some(102))
        .await
        .unwrap();
    assert_eq!(lc_spend_before_poll.status, "confirmed");
    assert_eq!(lc_spend_before_poll.block_height, Some(104));
    assert_eq!(lc_spend_before_poll.confirmations, 2);

    // Unknown never-seen txid -> "unknown" (never reorg).
    let lc_unk = node_a
        .handle
        .get_tx_status(Hash384([0xAB; 48]), None, None, Some(102))
        .await
        .unwrap();
    assert_eq!(lc_unk.status, "unknown");
    assert!(!lc_unk.in_mempool);

    // Real competing-branch reorg test: restart isolated node_b at height 102, mine tx_fork on B (1 block -> 103).
    // Meanwhile A is already at height 105 (heavier work), so connecting B -> A triggers a real reorg!
    let node_b2 = RunningNode::start(make_cfg(dir.path().join("b"), clock))
        .await
        .unwrap();
    let op2 = OutPoint {
        txid: Hash384::from_hex(&mature_2.txid).unwrap(),
        output_index: mature_2.vout,
    };
    let rec2 = UtxoRecord {
        amount: mature_2.amount_atomic.parse().unwrap(),
        owner: alice.owner,
        created_height: mature_2.created_height,
        is_coinbase: mature_2.is_coinbase,
    };
    let (tx_fork_raw, tx_fork_id) =
        build_signed_tx(&alice, &bob.address, op2, rec2, 103, 200_000_000);
    node_b2
        .handle
        .submit_raw_tx(tx_fork_raw, None)
        .await
        .unwrap();
    let fork_ids = node_b2
        .handle
        .mine_blocks_local(1, bob.owner, Some(gen_ts + 25_000))
        .await
        .unwrap();
    let fork_b103 = fork_ids[0];
    let lc_fork_before = node_b2
        .handle
        .get_tx_status(tx_fork_id, None, None, Some(102))
        .await
        .unwrap();
    assert_eq!(lc_fork_before.status, "confirmed");
    assert_eq!(
        lc_fork_before.block_id.as_deref(),
        Some(fork_b103.to_hex().as_str())
    );

    // Connect B2 to A (height 105, heavier work) -> B2 reorganizes off fork_b103!
    let a_tip_id = node_a.handle.status().await.unwrap().active_tip.id;
    node_b2
        .handle
        .dial_peer(node_a.handle.p2p_listen_addr())
        .await
        .unwrap();
    wait_for_tip(&node_b2.handle, &a_tip_id, Duration::from_secs(30)).await;

    // Querying tx_fork_id with old fork_b103 hint MUST show hint_block_on_active_chain=false!
    let lc_fork_after = node_b2
        .handle
        .get_tx_status(tx_fork_id, Some(fork_b103), Some(103), Some(102))
        .await
        .unwrap();
    assert_eq!(lc_fork_after.hint_block_on_active_chain, Some(false));
    assert!(
        lc_fork_after.status == "unknown" || lc_fork_after.status == "pending",
        "unexpected post-reorg status: {}",
        lc_fork_after.status
    );

    // Verify tx1 (mined in A's canonical b103) is confirmed on B2 as well.
    let lc_win = node_b2
        .handle
        .get_tx_status(tx1_id, Some(b103_ids[0]), Some(103), Some(102))
        .await
        .unwrap();
    assert_eq!(lc_win.status, "confirmed");
    assert_eq!(lc_win.block_id.as_deref(), Some(b103_hex.as_str()));
    assert_eq!(lc_win.hint_block_on_active_chain, Some(true));

    // Also test same-height different block_id: B2 querying with old fork_b103 hint for a tx re-confirmed in A's canonical b103.
    let lc_reconf = node_b2
        .handle
        .get_tx_status(tx1_id, Some(fork_b103), Some(103), Some(102))
        .await
        .unwrap();
    assert_eq!(lc_reconf.status, "confirmed");
    assert_eq!(lc_reconf.block_id.as_deref(), Some(b103_hex.as_str()));
    assert_eq!(lc_reconf.hint_block_on_active_chain, Some(false));

    node_b2.handle.shutdown().await;
    node_a.handle.shutdown().await;
}
